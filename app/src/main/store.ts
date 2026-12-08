import { segmentSpeaker, speakerName } from './speakerName'
import type { CallSample } from './callNames/attribute'
import type { TranscriptionState } from '../shared/transcription'
import { eventIds, type CalEvent } from './calendar'
import { matchSearchPeople, uniqueSearchPeople } from '../shared/searchPeople'
import { oneEdit, parseSearchQuery, searchWords, type SearchOptions } from '../shared/searchQuery'
import { echoConfidence } from './asr/echo'
import { backfillPeople, rememberPeople, resolvePeople, searchPeopleIndex } from './people'
import { attendeeMembership, companyDomain, isRoom, matchingOwnEmail, normalizedEmail, personEmail, sameAttendeeMembership } from '../shared/people'
import type { MeetingSearch, SearchResult } from '../shared/types'
import type { FolderSuggestionRecord } from '../shared/folderSuggestion'
import { unusedPreparedNote } from '../shared/agendaNote'
import { speakerOrder } from '../shared/speakerColors'
import { DatabaseSync } from 'node:sqlite'
import { randomUUID } from 'node:crypto'
import { sourceOf, type TitleSource } from './titles'
import { libraryTables } from './library/store'
import { DEFAULT_FOLDER_APPEARANCE, isFolderIcon, isFolderColor, type FolderAppearance } from '../shared/folderAppearance'
import { mdToDoc, type PMNode } from '../shared/markdown'

type Row = Record<string, unknown>

export type Person = { name: string; email: string | null }
export type Meeting = {
  id: string; title: string; startedAt: number; endedAt: number | null; eventId: string | null
  /** Calendar lookup date can differ from the recording date after manual linking. */
  eventStartedAt?: number | null
  /** Last successfully read calendar details remain available without calendar access. */
  eventEndedAt?: number | null
  eventTitle?: string | null
  eventCalendarName?: string | null
  eventCalendarSource?: string | null
  /** The event address, or a known own address matching an attendee on an unlinked note. */
  ownEmail?: string | null
  source?: string
  sourceId?: string
  app: string | null; attendees: Person[]; state: 'prepared' | 'recording' | 'stopped' | 'done'
  /** the language most of it was said in (whisper's name, e.g. "spanish"), once its transcript is done */
  language: string | null
  /** where the title came from: only a generic or auto one is replaced by a title from the notes */
  titleSource: TitleSource
  /** Preserve the saved list on calendar links after a manual edit or an import without edit history. */
  keepAttendees?: boolean
  /** Recorded duration when pauses or resumed sessions make wall duration inaccurate. */
  durationMs?: number
  /** Some recorded audio still needs a saved transcript, including earlier sessions. */
  transcriptionPending?: boolean
  /** This recording is transcribed from its saved audio rather than live. */
  transcriptionDeferred?: boolean
  summaryManual?: boolean
  transcriptionState?: TranscriptionState | null
  transcriptionAgain?: boolean
  /** when it was moved to the Trash; there it is out of every list, search and chat until restored */
  trashedAt?: number
}
/** speaker: 'me' on the mic; on the other side the name the call app showed talking (callNames), null for Them */
export type Segment = { id: number; meetingId: string; track: 'me' | 'them'; startMs: number; endMs: number; text: string; speaker: string | null
  /** an echo of the other side found on the mic: kept, but out of the transcript, notes, search and export until shown again */
  hidden?: boolean
  /** High-confidence echo: retained for recovery, omitted from inline disclosures. */
  echoConfident?: boolean
  /** Shared display-only palette index, supplied by the transcript bridge. */
  speakerColor?: number }
export type Notes = { mine: string; enhanced: string | null; edited: boolean }

const toMeeting = (r: Row): Meeting => ({
  ...(r.summary_manual ? { summaryManual: true } : {}),
  ...(r.transcription_state ? { transcriptionState: r.transcription_state as TranscriptionState } : {}),
  ...(r.transcription_again ? { transcriptionAgain: true } : {}),
  ...(r.transcription_deferred ? { transcriptionDeferred: true } : {}),
  ...(r.transcription_pending ? { transcriptionPending: true } : {}),
  id: String(r.id), title: String(r.title), startedAt: Number(r.started_at), endedAt: r.ended_at == null ? null : Number(r.ended_at),
  eventId: r.event_id == null ? null : String(r.event_id), app: r.app == null ? null : String(r.app),
  attendees: JSON.parse(String(r.attendees)), state: r.state as Meeting['state'], language: r.language == null ? null : String(r.language),
  ...(r.keep_attendees ? { keepAttendees: true } : {}),
  titleSource: (r.title_source ?? 'user') as TitleSource,
  ...(r.source == null ? {} : { source: String(r.source) }),
  ...(r.source_id == null ? {} : { sourceId: String(r.source_id) }),
  ...(r.own_email == null ? {} : { ownEmail: String(r.own_email) }),
  ...(r.event_started_at == null ? {} : { eventStartedAt: Number(r.event_started_at) }),
  ...(r.event_ended_at == null ? {} : { eventEndedAt: Number(r.event_ended_at) }),
  ...(r.event_title == null ? {} : { eventTitle: String(r.event_title) }),
  ...(r.event_calendar_name == null ? {} : { eventCalendarName: String(r.event_calendar_name) }),
  ...(r.event_calendar_source == null ? {} : { eventCalendarSource: String(r.event_calendar_source) }),
  ...(r.duration_ms == null ? {} : { durationMs: Number(r.duration_ms) }),
  ...(r.trashed_at == null ? {} : { trashedAt: Number(r.trashed_at) }),
})
const draftLine = (s: Omit<Segment, 'id'>) => ({ ...s, speaker: segmentSpeaker(s.speaker) })
export const readDraftLines = (payload: unknown): Omit<Segment, 'id'>[] => JSON.parse(String(payload)).map(draftLine)

const toSegment = (r: Row): Segment => ({
  id: Number(r.id), meetingId: String(r.meeting_id), track: r.track as Segment['track'], startMs: Number(r.start_ms), endMs: Number(r.end_ms),
  text: String(r.text), speaker: segmentSpeaker(r.speaker), hidden: Number(r.hidden ?? 0) === 1,
  ...(Number(r.echo_confident ?? 0) === 1 ? { echoConfident: true } : {}),
})

/** Chinese, Japanese and Korean letters: searched by pairs of characters (they have NOFOLDERS_P between words) */
const CJK = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]/u
const CJK_RUNS = /[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}]+/gu

/** A named group of meetings; a meeting can be in several. count: how many meetings are in it */
export type Folder = FolderAppearance & { id: string; name: string; createdAt: number; count: number; /** its newest meeting's start; none when empty */ latestAt?: number }
const toFolder = (r: Row): Folder => ({ id: String(r.id), name: String(r.name), createdAt: Number(r.created_at), count: Number(r.count ?? 0), ...folderAppearance(r.icon, r.color),
  ...(r.latest_at == null ? {} : { latestAt: Number(r.latest_at) }) })
const folderAppearance = (icon: unknown, color: unknown): FolderAppearance => ({ icon: isFolderIcon(icon) ? icon : 'folder', color: isFolderColor(color) ? color : 'default' })
/** a meeting column's value is not a meeting in the Trash */
const notTrashed = (col: string) => ` AND ${col} NOT IN (SELECT id FROM meetings WHERE trashed_at IS NOT NULL)`
const FOLDER_COLS = `sp.*, (SELECT count(*) FROM folder_meetings x WHERE x.folder_id = sp.id${notTrashed('x.meeting_id')}) AS count,
  (SELECT max(m.started_at) FROM folder_meetings x JOIN meetings m ON m.id = x.meeting_id WHERE x.folder_id = sp.id AND m.trashed_at IS NULL) AS latest_at`
/** a folder name: one line, trimmed, at most 200 characters; blank is no name */
const folderName = (name: string) => name.replace(/\s+/g, ' ').trim().slice(0, 200)

export type MeetingCard = Meeting & { /** the first words of the notes, plain text; empty with none yet */ preview: string; folders?: Array<Pick<Folder, 'id' | 'name' | 'icon' | 'color'>> }
export type SnippetPart = { text: string; hit: boolean }
export type SearchHit = { meetingId: string; snippet: string; parts: SnippetPart[]; confident?: boolean; snippetField?: SearchResult['snippetField'] }

// where a matched word starts and ends in a snippet: characters no note or transcript contains
const OPEN = '\u0002', CLOSE = '\u0003'

const nodeText = (node: PMNode): string => node.text ?? (node.content ?? []).map(nodeText).join('')
const entities = new Map([['amp', '&'], ['lt', '<'], ['gt', '>'], ['quot', '"'], ['apos', "'"], ['nbsp', '\u00a0']])
/** Decode after Markdown so escaped markup stays literal; FTS can mark a word inside an entity. */
function decodeEntities(text: string): string {
  return text.replace(/&([#\w\x02\x03]+);/g, (entity, marked: string) => {
    const name = marked.replace(/[\x02\x03]/g, '')
    const point = /^#x[\da-f]+$/i.test(name) ? parseInt(name.slice(2), 16) : /^#\d+$/.test(name) ? Number(name.slice(1)) : undefined
    const decoded = entities.get(name)
      ?? (point === undefined ? undefined : point > 0 && point <= 0x10ffff && !(point >= 0xd800 && point <= 0xdfff) ? String.fromCodePoint(point) : '\uFFFD')
    if (decoded === undefined) return entity
    const visible = decoded.replace(/[\x02\x03]/g, '')
    return marked.includes(OPEN) ? OPEN + visible + CLOSE : visible
  })
}
/** Use the editor's Markdown parser, then discard formatting and link destinations. */
function plainLine(line: string): string {
  const body = line.replace(/^\s*#{1,6}\s+/, '').replace(/^\s*(?:[-*+]|\d+[.)])\s+/, '').replace(/^\[[ xX]\]\s+/, '')
  return decodeEntities(nodeText(mdToDoc(body, { inlineCode: true })))
}
const HEADING_LINE = /^\s*#{1,6}\s+/
/** a heading ends with a dot between it and what follows, so "Budget" and "The Q3 budget…" don't run together */
const plain = (md: string) => md.split('\n').map(l => {
  const text = plainLine(l)
  return text + (HEADING_LINE.test(l) && text.trim() ? ' ·' : '')
}).join(' ').replace(/\s+/g, ' ').replace(/\s*·\s*$/, '').trim()

/** the first lines of the notes, headings left out (they say little on their own) */
function previewOf(enhanced: string | null, mine: string): string {
  const md = enhanced?.trim() ? enhanced : mine
  const body = md.split('\n').filter((l) => !HEADING_LINE.test(l)).join('\n')
  const text = plain(body.trim() ? body : md)
  return text.length > 240 ? text.slice(0, 240).replace(/\s+\S*$/, '') + '…' : text
}

/** an FTS snippet with OPEN/CLOSE marks → pieces of plain text */
function partsOf(snippet: string): SnippetPart[] {
  const parts: SnippetPart[] = []
  const text = plain(snippet), words = [...text.matchAll(/\S+/g)]
  const first = Math.max(0, words.findIndex(w => w[0].includes(OPEN)) - 6), last = Math.min(words.length, first + 24)
  // Crop after cleaning: a raw FTS snippet can cut off the start of bold text or a link.
  const excerpt = (first ? '…' : '') + text.slice(words[first]?.index ?? 0, last < words.length ? words[last].index : text.length).trimEnd() + (last < words.length ? '…' : '')
  excerpt.split(OPEN).forEach((chunk, i) => {
    const [a, b] = i === 0 ? ['', chunk] : chunk.split(CLOSE).length > 1 ? [chunk.split(CLOSE)[0], chunk.split(CLOSE).slice(1).join('')] : [chunk, '']
    if (a) parts.push({ text: a, hit: true })
    if (b) parts.push({ text: b, hit: false })
  })
  return parts
}
const hitOf = (meetingId: string, parts: SnippetPart[]): SearchHit => ({ meetingId, parts, snippet: parts.map((p) => p.text).join('') })

/** pairs of characters in each run (one character alone when that is all there is) */
const pairsOf = (runs: string[]) => [...new Set(runs.flatMap((r) => (r.length < 2 ? [r] : Array.from({ length: r.length - 1 }, (_, i) => r.slice(i, i + 2)))))]

/** a short piece of text around the first pair, every pair in it marked */
function around(raw: string, pairs: string[]): SnippetPart[] {
  const text = plain(raw)
  const first = Math.max(0, text.indexOf(pairs[0]))
  const from = Math.max(0, first - 24), to = Math.min(text.length, first + 48)
  const piece = text.slice(from, to)
  const marked = new Array<boolean>(piece.length).fill(false)
  for (const p of pairs) for (let i = piece.indexOf(p); i !== -1; i = piece.indexOf(p, i + 1)) marked.fill(true, i, i + p.length)
  const parts: SnippetPart[] = []
  if (from > 0) parts.push({ text: '…', hit: false })
  for (let i = 0; i < piece.length; i++) {
    const last = parts.at(-1)
    if (last && last.hit === marked[i]) last.text += piece[i]
    else parts.push({ text: piece[i], hit: marked[i] })
  }
  if (to < text.length) parts.push({ text: '…', hit: false })
  return parts
}

/**
 * What the iPhone has to fetch again, by trigger so every write path is seen (the app, backup import, the Trash).
 * One row per thing: a new change drops its older row, so the log never outgrows what it describes and a
 * phone behind by any amount gets each thing once. companion/records.ts reads it.
 */
const COMPANION_SOURCES: Array<{ table: string; entity: string; id: string; update: string }> = [
  // only what the phone shows: opening a note or a folder suggestion is no change to it
  { table: 'meetings', entity: 'meeting', id: 'id', update: 'title, started_at, ended_at, attendees, app, trashed_at, language' },
  { table: 'notes', entity: 'notes', id: 'meeting_id', update: 'mine, enhanced' },
  { table: 'segments', entity: 'segments', id: 'meeting_id', update: 'start_ms, end_ms, text, speaker, hidden' },
  { table: 'folders', entity: 'folder', id: 'id', update: 'name' },
  { table: 'folder_meetings', entity: 'folderMembers', id: 'folder_id', update: 'folder_id, meeting_id' },
  { table: 'people', entity: 'people', id: 'email', update: 'display_name' },
]
/** Raise when the triggers change: a database with an older set gets them made again. */
const COMPANION_TRIGGERS = 1
function companionTables(db: DatabaseSync) {
  // one transaction: a crash between making the log and filling it would leave old history out for good
  db.exec('BEGIN')
  try {
    const fresh = !db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'companion_changes'").get()
    db.exec(`CREATE TABLE IF NOT EXISTS companion_changes (seq INTEGER PRIMARY KEY AUTOINCREMENT, entity TEXT NOT NULL, entity_id TEXT NOT NULL, at INTEGER NOT NULL);
      CREATE UNIQUE INDEX IF NOT EXISTS companion_changes_entity ON companion_changes(entity, entity_id);
      CREATE TABLE IF NOT EXISTS companion_devices (id TEXT PRIMARY KEY, name TEXT NOT NULL, public_key TEXT NOT NULL, paired_at INTEGER NOT NULL, last_seen INTEGER);
      CREATE TABLE IF NOT EXISTS companion_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);`)
    // the epoch names this log: a phone seeing a new one starts again from 0 (its seq numbers mean nothing here)
    db.prepare(`INSERT ${fresh ? 'OR REPLACE' : 'OR IGNORE'} INTO companion_meta (key, value) VALUES ('epoch', ?)`).run(randomUUID())
    const version = db.prepare("SELECT value FROM companion_meta WHERE key = 'triggers'").get()?.value
    if (fresh || Number(version) !== COMPANION_TRIGGERS) {
      for (const r of db.prepare("SELECT name FROM sqlite_master WHERE type = 'trigger' AND name LIKE 'companion\\_%' ESCAPE '\\'").all()) db.exec(`DROP TRIGGER "${String(r.name)}"`)
      // delete then insert, not OR REPLACE: an upsert outside a trigger overrides its conflict policy
      const log = (entity: string, id: string) => `DELETE FROM companion_changes WHERE entity = '${entity}' AND entity_id = ${id};
        INSERT INTO companion_changes (entity, entity_id, at) VALUES ('${entity}', ${id}, CAST(unixepoch('subsec') * 1000 AS INTEGER));`
      for (const s of COMPANION_SOURCES) {
        db.exec(`CREATE TRIGGER companion_${s.table}_ai AFTER INSERT ON ${s.table} BEGIN ${log(s.entity, `new.${s.id}`)} END;
          CREATE TRIGGER companion_${s.table}_ad AFTER DELETE ON ${s.table} BEGIN ${log(s.entity, `old.${s.id}`)} END;
          CREATE TRIGGER companion_${s.table}_au AFTER UPDATE OF ${s.update} ON ${s.table} BEGIN ${log(s.entity, `old.${s.id}`)} ${log(s.entity, `new.${s.id}`)} END;`)
      }
      db.prepare("INSERT OR REPLACE INTO companion_meta (key, value) VALUES ('triggers', ?)").run(String(COMPANION_TRIGGERS))
    }
    // a database from before the log: everything in it is new to a phone
    if (fresh) for (const s of COMPANION_SOURCES) db.exec(`INSERT OR IGNORE INTO companion_changes (entity, entity_id, at) SELECT DISTINCT '${s.entity}', ${s.id}, 0 FROM ${s.table}`)
    db.exec('COMMIT')
  } catch (e) { db.exec('ROLLBACK'); throw e }
}

/** Meetings, transcripts and notes in one SQLite file, with full-text search. */
export type DbFactory = (file: string) => DatabaseSync
export class Store {
  /** public only so tests can poke at tables */
  readonly db: DatabaseSync
  constructor(file: string, openDb?: DbFactory) {
    this.db = openDb ? openDb(file) : new DatabaseSync(file)
    this.db.exec(`
      PRAGMA journal_mode = WAL;
      PRAGMA foreign_keys = ON;
      CREATE TABLE IF NOT EXISTS own_emails (email TEXT PRIMARY KEY);
      CREATE TABLE IF NOT EXISTS meetings (
        id TEXT PRIMARY KEY, title TEXT NOT NULL, started_at INTEGER NOT NULL, ended_at INTEGER, event_id TEXT, app TEXT,
        attendees TEXT NOT NULL DEFAULT '[]', state TEXT NOT NULL, language TEXT);
      CREATE INDEX IF NOT EXISTS meetings_started ON meetings(started_at);
      CREATE INDEX IF NOT EXISTS meetings_event ON meetings(event_id);
      CREATE TABLE IF NOT EXISTS segments (
        id INTEGER PRIMARY KEY AUTOINCREMENT, meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
        track TEXT NOT NULL, start_ms INTEGER NOT NULL, end_ms INTEGER NOT NULL, text TEXT NOT NULL, speaker TEXT);
      CREATE INDEX IF NOT EXISTS segments_meeting ON segments(meeting_id, start_ms);
      CREATE TABLE IF NOT EXISTS notes (
        id INTEGER PRIMARY KEY AUTOINCREMENT, meeting_id TEXT NOT NULL UNIQUE REFERENCES meetings(id) ON DELETE CASCADE,
        mine TEXT NOT NULL DEFAULT '', enhanced TEXT, edited INTEGER NOT NULL DEFAULT 0);

      CREATE VIRTUAL TABLE IF NOT EXISTS segments_fts USING fts5(text, content='segments', content_rowid='id');
      CREATE TRIGGER IF NOT EXISTS segments_ai AFTER INSERT ON segments BEGIN
        INSERT INTO segments_fts(rowid, text) VALUES (new.id, new.text); END;


      CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(mine, enhanced, content='notes', content_rowid='id');
      CREATE TRIGGER IF NOT EXISTS notes_ai AFTER INSERT ON notes BEGIN
        INSERT INTO notes_fts(rowid, mine, enhanced) VALUES (new.id, new.mine, new.enhanced); END;
      CREATE TRIGGER IF NOT EXISTS notes_ad AFTER DELETE ON notes BEGIN
        INSERT INTO notes_fts(notes_fts, rowid, mine, enhanced) VALUES ('delete', old.id, old.mine, old.enhanced); END;
      CREATE TRIGGER IF NOT EXISTS notes_au AFTER UPDATE ON notes BEGIN
        INSERT INTO notes_fts(notes_fts, rowid, mine, enhanced) VALUES ('delete', old.id, old.mine, old.enhanced);
        INSERT INTO notes_fts(rowid, mine, enhanced) VALUES (new.id, new.mine, new.enhanced); END;

      CREATE TABLE IF NOT EXISTS chat_turns (
        id INTEGER PRIMARY KEY AUTOINCREMENT, meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
        question TEXT NOT NULL, answer TEXT NOT NULL DEFAULT '', stopped INTEGER NOT NULL DEFAULT 0);
      CREATE INDEX IF NOT EXISTS chat_turns_meeting ON chat_turns(meeting_id, id);

      CREATE TABLE IF NOT EXISTS folders (id TEXT PRIMARY KEY, name TEXT NOT NULL, created_at INTEGER NOT NULL);
      -- which meetings are in which folder: deleting either side drops the link, never the other side
      CREATE TABLE IF NOT EXISTS folder_meetings (
        folder_id TEXT NOT NULL REFERENCES folders(id) ON DELETE CASCADE, meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE,
        added_at INTEGER NOT NULL, PRIMARY KEY (folder_id, meeting_id));
      CREATE INDEX IF NOT EXISTS folder_meetings_meeting ON folder_meetings(meeting_id);
    `)
    const folderCols = (this.db.prepare('PRAGMA table_info(folders)').all() as Row[]).map((r) => r.name)
    if (!folderCols.includes('icon')) this.db.exec("ALTER TABLE folders ADD COLUMN icon TEXT NOT NULL DEFAULT 'folder'")
    if (!folderCols.includes('color')) this.db.exec("ALTER TABLE folders ADD COLUMN color TEXT NOT NULL DEFAULT 'default'")
    if (!folderCols.includes('position')) this.db.exec('ALTER TABLE folders ADD COLUMN position INTEGER')
    // notes tables made before "edited" existed (the developers' own copies) get it added
    const cols = (this.db.prepare('PRAGMA table_info(notes)').all() as Row[]).map((r) => String(r.name))
    if (!cols.includes('edited')) this.db.exec('ALTER TABLE notes ADD COLUMN edited INTEGER NOT NULL DEFAULT 0')
    const meetingCols = (this.db.prepare('PRAGMA table_info(meetings)').all() as Row[]).map((r) => String(r.name))
    if (!meetingCols.includes('dismissed_attendees')) this.db.exec('ALTER TABLE meetings ADD COLUMN dismissed_attendees TEXT')
    for (const [name, type] of [['suggested_folder_id', 'TEXT'], ['suggestion_state', 'TEXT'], ['suggestion_confidence', 'REAL'], ['suggestion_attempt', 'TEXT']]) {
      if (!meetingCols.includes(name)) this.db.exec(`ALTER TABLE meetings ADD COLUMN ${name} ${type}`)
    }
    if (!meetingCols.includes('prepared_event_end')) this.db.exec('ALTER TABLE meetings ADD COLUMN prepared_event_end INTEGER')
    if (!meetingCols.includes('last_opened_at')) this.db.exec('ALTER TABLE meetings ADD COLUMN last_opened_at INTEGER')
    if (!meetingCols.includes('speaker_order')) this.db.exec("ALTER TABLE meetings ADD COLUMN speaker_order TEXT NOT NULL DEFAULT '[]'")
    for (const name of ['source', 'source_id']) if (!meetingCols.includes(name)) this.db.exec(`ALTER TABLE meetings ADD COLUMN ${name} TEXT`)
    for (const [name, type] of [['event_ended_at', 'INTEGER'], ['event_title', 'TEXT'], ['event_calendar_name', 'TEXT'], ['event_calendar_source', 'TEXT'], ['own_email', 'TEXT']]) {
      if (!meetingCols.includes(name)) this.db.exec(`ALTER TABLE meetings ADD COLUMN ${name} ${type}`)
    }
    if (!meetingCols.includes('event_started_at')) this.db.exec('ALTER TABLE meetings ADD COLUMN event_started_at INTEGER')
    if (!meetingCols.includes('transcription_state')) this.db.exec('ALTER TABLE meetings ADD COLUMN transcription_state TEXT')
    if (!meetingCols.includes('transcription_was_pending')) this.db.exec('ALTER TABLE meetings ADD COLUMN transcription_was_pending INTEGER NOT NULL DEFAULT 0')
    if (!meetingCols.includes('transcription_again')) this.db.exec('ALTER TABLE meetings ADD COLUMN transcription_again INTEGER NOT NULL DEFAULT 0')
    this.db.exec('CREATE TABLE IF NOT EXISTS recording_speakers (meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE, samples TEXT NOT NULL)')
    this.db.exec('CREATE TABLE IF NOT EXISTS transcription_drafts (meeting_id TEXT NOT NULL REFERENCES meetings(id) ON DELETE CASCADE, payload TEXT NOT NULL)')
    if (!meetingCols.includes('summary_manual')) this.db.exec('ALTER TABLE meetings ADD COLUMN summary_manual INTEGER NOT NULL DEFAULT 0')
    if (!meetingCols.includes('transcription_deferred')) this.db.exec('ALTER TABLE meetings ADD COLUMN transcription_deferred INTEGER NOT NULL DEFAULT 0')
    if (!meetingCols.includes('transcription_pending')) this.db.exec('ALTER TABLE meetings ADD COLUMN transcription_pending INTEGER NOT NULL DEFAULT 0')
    if (!meetingCols.includes('duration_ms')) this.db.exec('ALTER TABLE meetings ADD COLUMN duration_ms INTEGER')
    if (!meetingCols.includes('language')) this.db.exec('ALTER TABLE meetings ADD COLUMN language TEXT')
    if (!meetingCols.includes('trashed_at')) this.db.exec('ALTER TABLE meetings ADD COLUMN trashed_at INTEGER')
    // Existing notes and older backups have no attendee edit history, including lists cleared by hand.
    if (!meetingCols.includes('keep_attendees')) this.db.exec('ALTER TABLE meetings ADD COLUMN keep_attendees INTEGER NOT NULL DEFAULT 1')
    if (!meetingCols.includes('title_source')) {
      // meetings from before: worked out from the title and the event, as a new one would be
      this.db.exec("ALTER TABLE meetings ADD COLUMN title_source TEXT NOT NULL DEFAULT 'user'")
      const set = this.db.prepare('UPDATE meetings SET title_source = ? WHERE id = ?')
      for (const r of this.db.prepare('SELECT id, title, event_id FROM meetings').all() as Row[]) set.run(sourceOf(String(r.title), r.event_id == null ? null : String(r.event_id)), String(r.id))
    }
    // who was at the meeting when its notes were written (a "names" column from voice naming is left as it is, unread)
    if (!(this.db.prepare('PRAGMA table_info(notes)').all() as Row[]).some((r) => r.name === 'written_with')) this.db.exec('ALTER TABLE notes ADD COLUMN written_with TEXT')
    const segmentCols = (this.db.prepare('PRAGMA table_info(segments)').all() as Row[]).map((r) => String(r.name))
    if (!segmentCols.includes('hidden')) this.db.exec('ALTER TABLE segments ADD COLUMN hidden INTEGER NOT NULL DEFAULT 0')
    if (!segmentCols.includes('echo_confident')) {
      this.db.exec('BEGIN')
      try {
        this.db.exec('ALTER TABLE segments ADD COLUMN echo_confident INTEGER NOT NULL DEFAULT 0')
        // Old hidden lines lack span audio: only their strong word matches can be upgraded.
        const meetings = this.db.prepare('SELECT DISTINCT meeting_id FROM segments WHERE hidden = 1').all() as Row[]
        const mark = this.db.prepare('UPDATE segments SET echo_confident = 1 WHERE id = ?')
        for (const meeting of meetings) {
          const lines = this.segments(String(meeting.meeting_id), { hidden: true }), them = lines.filter(line => line.track === 'them')
          for (const line of lines) if (line.hidden && line.track === 'me' && echoConfidence(line, them, { echo: true }) === 'high') mark.run(line.id)
        }
        this.db.exec('COMMIT')
      } catch (e) { this.db.exec('ROLLBACK'); throw e }
    }
    // hidden lines are never in the search index, so their deletes and updates must not touch it (an FTS 'delete' of a row
    // that was never indexed corrupts the index). Made fresh on every open: a database from before keeps its old triggers otherwise.
    this.db.exec(`DROP TRIGGER IF EXISTS segments_au; DROP TRIGGER IF EXISTS segments_ad;
      CREATE TRIGGER segments_ad AFTER DELETE ON segments WHEN old.hidden = 0 BEGIN INSERT INTO segments_fts(segments_fts, rowid, text) VALUES ('delete', old.id, old.text); END;
      CREATE TRIGGER segments_au AFTER UPDATE OF text, speaker ON segments WHEN new.hidden = 0 BEGIN INSERT INTO segments_fts(segments_fts, rowid, text) VALUES ('delete', old.id, old.text); INSERT INTO segments_fts(rowid, text) VALUES (new.id, new.text); END;`)
    if (!(this.db.prepare('PRAGMA table_info(chat_turns)').all() as Row[]).some((r) => r.name === 'stopped')) this.db.exec('ALTER TABLE chat_turns ADD COLUMN stopped INTEGER NOT NULL DEFAULT 0')
    const hadPeople = this.db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'people'").get()
    this.db.exec('CREATE TABLE IF NOT EXISTS people (email TEXT PRIMARY KEY, display_name TEXT, seen_names TEXT NOT NULL DEFAULT "[]", first_seen INTEGER NOT NULL, last_seen INTEGER NOT NULL)')
    if (!hadPeople) backfillPeople(this.db)
    companionTables(this.db)
    // chat across meetings: its chunks, vectors and saved conversations (library/store.ts)
    libraryTables(this.db)
    // voices told apart by letter (Speaker A, B) are gone: a database from then loses the letters, so those lines say Them
    if (this.db.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'speakers'").get()) {
      this.db.exec("UPDATE segments SET speaker = NULL WHERE track = 'them'; DROP TABLE speakers")
    }
    // Meetings recorded before transcripts were tracked (0.3.15) were never marked as waiting: a finished one with not
    // one line is marked once, so a recording made before the speech model was in gets transcribed (#30). Once only: a
    // meeting that really had nothing to transcribe is not tried on every launch. Version 1 (0.3.31) marked stopped
    // meetings only; one whose empty notes were written is done, so version 2 marks those too.
    if (Number((this.db.prepare('PRAGMA user_version').get() as Row).user_version) < 2) {
      this.db.exec(`UPDATE meetings SET transcription_pending = 1 WHERE state IN ('stopped', 'done') AND trashed_at IS NULL
        AND NOT EXISTS (SELECT 1 FROM segments s WHERE s.meeting_id = meetings.id)`)
      this.db.exec('PRAGMA user_version = 2')
    }
  }
  private readMeeting(r: Row): Meeting {
    const { ownEmail: savedOwnEmail, ...m } = toMeeting(r)
    const ownEmail = m.eventId ? normalizedEmail(savedOwnEmail) : matchingOwnEmail(m.attendees, this.ownEmails())
    return { ...m, ...(ownEmail ? { ownEmail } : {}), attendees: resolvePeople(this.db, m.attendees) }
  }
  renameAttendee(id: string, index: number, raw: string, address?: string | null): boolean {
    const name = raw.replace(/\s+/g, ' ').trim().slice(0, 200)
    const row = this.db.prepare('SELECT attendees FROM meetings WHERE id = ?').get(id)
    if (!row || !name || !Number.isInteger(index) || index < 0) return false
    const people = JSON.parse(String(row.attendees)) as Person[], person = people[index]
    if (!person) return false
    const previousEmail = person.email ? personEmail(person.email) : null
    const email = address === undefined ? previousEmail : normalizedEmail(address)
    if (address?.trim() && (!email || email.length > 200)) return false
    return this.writeAtomically(() => {
      const changedAddress = email !== previousEmail
      const known = changedAddress && email && this.db.prepare('SELECT 1 FROM people WHERE email = ?').get(email)
      if (email && !known) {
        rememberPeople(this.db, [changedAddress ? { name, email } : person])
        this.db.prepare('UPDATE people SET display_name = ? WHERE email = ?').run(name, email)
      }
      if (!email || changedAddress) {
        const previous = attendeeMembership(people)
        if (email && people.some((p, i) => i !== index && p.email && personEmail(p.email) === email)) people.splice(index, 1)
        else people[index] = known ? resolvePeople(this.db, [{ name: '', email }])[0] : { name, email }
        const renamed = attendeeMembership(people)
        this.db.prepare('UPDATE meetings SET attendees = ?, dismissed_attendees = CASE WHEN dismissed_attendees = ? THEN ? END WHERE id = ?')
          .run(JSON.stringify(people), previous, renamed, id)
        if (sameAttendeeMembership(this.writtenWith(id), previous)) this.setWrittenWith(id, renamed)
      }
      this.db.prepare('UPDATE meetings SET keep_attendees = 1 WHERE id = ?').run(id)
      return true
    })
  }
  hasPersonDisplayName(email: string): boolean {
    return !!this.db.prepare('SELECT 1 FROM people WHERE email = ? AND display_name IS NOT NULL').get(personEmail(email))
  }
  ownEmails(): string[] {
    return this.db.prepare('SELECT email FROM own_emails ORDER BY email').all().map(r => String(r.email))
  }
  rememberOwnEmail(value: string | null | undefined) {
    const email = normalizedEmail(value)
    return !!email && this.db.prepare('INSERT OR IGNORE INTO own_emails (email) VALUES (?)').run(email).changes > 0
  }
  close() { this.db.close() }

  private writeAtomically<T>(write: () => T): T {
    this.db.exec('SAVEPOINT meeting_write')
    try {
      const result = write()
      this.db.exec('RELEASE meeting_write')
      return result
    } catch (error) {
      this.db.exec('ROLLBACK TO meeting_write; RELEASE meeting_write')
      throw error
    }
  }

  createMeeting(m: Omit<Meeting, 'id' | 'language' | 'titleSource'> & { language?: string | null; titleSource?: TitleSource; folderId?: string }, id: string = randomUUID()): Meeting {
    return this.writeAtomically(() => {
      const language = m.language ?? null
      const ownEmail = m.eventId ? normalizedEmail(m.ownEmail) : null
      this.rememberOwnEmail(ownEmail)
      const titleSource = m.titleSource ?? sourceOf(m.title, m.eventId)
      this.db.prepare('INSERT INTO meetings (id, title, started_at, ended_at, event_id, app, attendees, state, language, title_source, duration_ms, event_started_at, event_ended_at, event_title, event_calendar_name, event_calendar_source, source, source_id, transcription_pending, transcription_deferred, own_email, keep_attendees, summary_manual, transcription_state) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)')
        .run(id, m.title, m.startedAt, m.endedAt, m.eventId, m.app, JSON.stringify(m.attendees), m.state, language, titleSource, m.durationMs ?? null, m.eventStartedAt ?? null, m.eventEndedAt ?? null, m.eventTitle ?? null, m.eventCalendarName ?? null, m.eventCalendarSource ?? null, m.source ?? null, m.sourceId ?? null, Number(!!m.transcriptionPending), Number(!!m.transcriptionDeferred), ownEmail, Number(!!m.keepAttendees), Number(!!m.summaryManual), m.transcriptionState ?? null)
      rememberPeople(this.db, m.attendees)
      if (m.trashedAt != null) this.trashMeeting(id, m.trashedAt)
      if (m.folderId !== undefined) this.addToFolder(m.folderId, id)
      return this.meeting(id)!
    })
  }
  updateMeeting(id: string, patch: Partial<Omit<Meeting, 'id'>>) {
    if (patch.ownEmail) this.rememberOwnEmail(patch.ownEmail)
    if (patch.attendees) rememberPeople(this.db, patch.attendees)
    const col: Record<string, string> = { title: 'title', startedAt: 'started_at', endedAt: 'ended_at', eventId: 'event_id', eventStartedAt: 'event_started_at', eventEndedAt: 'event_ended_at', eventTitle: 'event_title', eventCalendarName: 'event_calendar_name', eventCalendarSource: 'event_calendar_source', ownEmail: 'own_email', app: 'app', attendees: 'attendees', keepAttendees: 'keep_attendees', state: 'state', language: 'language', titleSource: 'title_source', durationMs: 'duration_ms', transcriptionPending: 'transcription_pending', transcriptionDeferred: 'transcription_deferred', summaryManual: 'summary_manual', transcriptionState: 'transcription_state', transcriptionAgain: 'transcription_again', sourceId: 'source_id' }
    const keys = Object.keys(patch).filter((k) => k in col && (patch as Row)[k] !== undefined)
    if (!keys.length) return
    const vals = keys.map(k => {
      const value = (patch as Row)[k]
      if (k === 'attendees') return JSON.stringify(value)
      return typeof value === 'boolean' ? Number(value) : value as string | number | null
    })
    const assignments = keys.map(k => `${col[k]} = ?`)
    if (patch.attendees) {
      // Expire the dismissal on the first different set, even if the old set returns later.
      assignments.push('dismissed_attendees = CASE WHEN dismissed_attendees = ? THEN dismissed_attendees END')
      vals.push(attendeeMembership(patch.attendees))
    }
    this.db.prepare(`UPDATE meetings SET ${assignments.join(', ')} WHERE id = ?`).run(...vals, id)
  }
  /** Refresh every note still linked to this occurrence, including alternate calendar IDs. */
  rememberEvent(event: CalEvent): Meeting[] {
    this.rememberOwnEmail(event.ownEmail)
    const ids = eventIds(event)
    const values = [event.start, event.end, event.title, event.calendar?.name ?? null, event.calendar?.source ?? null, normalizedEmail(event.ownEmail)]
    const columns = ['event_started_at', 'event_ended_at', 'event_title', 'event_calendar_name', 'event_calendar_source', 'own_email']
    const rows = this.db.prepare(`UPDATE meetings SET ${columns.map(c => `${c} = ?`).join(', ')}
      WHERE event_id IN (${ids.map(() => '?').join(', ')}) AND (${columns.map(c => `${c} IS NOT ?`).join(' OR ')}) RETURNING *`)
      .all(...values, ...ids, ...values) as Row[]
    return rows.map(r => this.readMeeting(r))
  }
  /** Gone for good: its lines, notes and chat go with it (ON DELETE CASCADE; the search tables follow by trigger) */
  markPrepared(id: string, end: number) { this.db.prepare('UPDATE meetings SET prepared_event_end = ?, last_opened_at = ? WHERE id = ?').run(end, Date.now(), id) }
  noteOpened(id: string) { this.db.prepare('UPDATE meetings SET last_opened_at = ? WHERE id = ?').run(Date.now(), id) }
  tidyPrepared(now: number, keep: (id: string) => boolean): number {
    const rows = this.db.prepare(`SELECT m.*, n.mine, n.enhanced, n.edited,
      (SELECT count(*) FROM segments s WHERE s.meeting_id = m.id) AS segments,
      (SELECT count(*) FROM chat_turns c WHERE c.meeting_id = m.id) AS chats
      FROM meetings m LEFT JOIN notes n ON n.meeting_id = m.id WHERE m.state = 'prepared' AND m.prepared_event_end IS NOT NULL AND m.trashed_at IS NULL
      AND NOT EXISTS (SELECT 1 FROM folder_meetings fm WHERE fm.meeting_id = m.id)`).all() as Row[]
    let removed = 0
    for (const r of rows) {
      if (!unusedPreparedNote({ state: String(r.state), eventEnd: r.prepared_event_end == null ? null : Number(r.prepared_event_end),
        openedAt: r.last_opened_at == null ? null : Number(r.last_opened_at), mine: String(r.mine ?? ''), enhanced: r.enhanced == null ? null : String(r.enhanced),
        segments: Number(r.segments), userEdited: !!r.edited || r.title_source === 'user' || Number(r.chats) > 0 }, now) || keep(String(r.id))) continue
      this.deleteMeeting(String(r.id)); removed++
    }
    return removed
  }
  deleteMeeting(id: string) { this.db.prepare('DELETE FROM meetings WHERE id = ?').run(id) }
  /**
   * Moved to the Trash: everything of it stays (lines, notes, audio, its places in folders) so a restore puts it back
   * as it was, but every list, search and chat leaves it out. Never while it records. false: it wasn't moved.
   */
  trashMeeting(id: string, now = Date.now()): boolean {
    return Number(this.db.prepare("UPDATE meetings SET trashed_at = ? WHERE id = ? AND state != 'recording' AND trashed_at IS NULL").run(now, id).changes) > 0
  }
  restoreMeeting(id: string) { this.db.prepare('UPDATE meetings SET trashed_at = NULL WHERE id = ?').run(id) }
  /** what is in the Trash, the last moved there first */
  trashed(): MeetingCard[] {
    const rows = this.db.prepare(`SELECT m.*, substr(n.mine, 1, 600) AS n_mine, substr(n.enhanced, 1, 600) AS n_enhanced FROM meetings m LEFT JOIN notes n ON n.meeting_id = m.id
      WHERE m.trashed_at IS NOT NULL ORDER BY m.trashed_at DESC, m.id`).all() as Row[]
    return rows.map((r) => ({ ...this.readMeeting(r), preview: previewOf(r.n_enhanced == null ? null : String(r.n_enhanced), r.n_mine == null ? '' : String(r.n_mine)) }))
  }
  /** meetings moved to the Trash before this time (due to be deleted for good) */
  trashedBefore(at: number): string[] {
    return (this.db.prepare('SELECT id FROM meetings WHERE trashed_at IS NOT NULL AND trashed_at < ? ORDER BY trashed_at').all(at) as Row[]).map((r) => String(r.id))
  }
  meeting(id: string): Meeting | undefined {
    const r = this.db.prepare('SELECT * FROM meetings WHERE id = ?').get(id) as Row | undefined
    return r ? this.readMeeting(r) : undefined
  }
  /** a meeting brought in from another app, by that app's own id for it (backups and imports keep it) */
  meetingFromSource(source: string, sourceId: string): Meeting | undefined {
    const r = this.db.prepare('SELECT * FROM meetings WHERE source = ? AND source_id = ? LIMIT 1').get(source, sourceId) as Row | undefined
    return r ? this.readMeeting(r) : undefined
  }
  /** EventKit ids include the occurrence date, so recurring meetings keep separate notes. */
  meetingForEvent(eventId: string): Meeting | undefined {
    const r = this.db.prepare('SELECT * FROM meetings WHERE event_id = ? AND trashed_at IS NULL ORDER BY started_at DESC, rowid DESC LIMIT 1').get(eventId) as Row | undefined
    return r ? this.readMeeting(r) : undefined
  }
  meetings({ before, limit }: { before?: number; limit: number }): Meeting[] {
    const rows = before == null
      ? this.db.prepare('SELECT * FROM meetings WHERE trashed_at IS NULL ORDER BY started_at DESC, rowid DESC LIMIT ?').all(limit)
      : this.db.prepare('SELECT * FROM meetings WHERE trashed_at IS NULL AND started_at < ? ORDER BY started_at DESC, rowid DESC LIMIT ?').all(before, limit)
    return (rows as Row[]).map(r => this.readMeeting(r))
  }

  /** Waiting or queued labels on meetings with nothing left to transcribe (recordings, not uploads or replacements): cleared, their ids returned */
  clearFinishedTranscriptionStates(): string[] {
    return (this.db.prepare(`UPDATE meetings SET transcription_state=NULL WHERE transcription_pending=0 AND transcription_again=0 AND COALESCE(source,'')!='audio-file'
      AND transcription_state IN ('queued','transcribing','waiting-model','waiting-recording') RETURNING id`).all() as Array<{ id: string }>).map(r => r.id)
  }
  /** Clear obsolete work on recording start, preserving its manual transcription choice. */
  clearTranscriptionState(id:string) { this.db.prepare("UPDATE meetings SET transcription_state=CASE WHEN transcription_state='manual' THEN 'manual' END,transcription_again=0 WHERE id=?").run(id);this.clearTranscriptionDraft(id) }
  interruptAudioPreparations() {
    this.db.prepare("UPDATE meetings SET transcription_state='error',transcription_pending=0 WHERE source='audio-file' AND transcription_state='preparing'").run()
  }
  beginTranscriptionReplacement(id:string) {
    this.clearTranscriptionDraft(id)
    this.db.prepare('UPDATE meetings SET transcription_was_pending=CASE WHEN transcription_again=1 THEN transcription_was_pending ELSE transcription_pending END, transcription_again=1 WHERE id=?').run(id)
  }
  cancelTranscriptionReplacement(id:string) {
    this.db.exec('BEGIN')
    try {
      this.clearTranscriptionDraft(id)
      this.db.prepare("UPDATE meetings SET transcription_pending=transcription_was_pending,transcription_state=CASE WHEN transcription_was_pending=1 THEN 'stopped' ELSE 'done' END,transcription_again=0,transcription_was_pending=0 WHERE id=?").run(id)
      this.db.exec('COMMIT')
    } catch(error) {this.db.exec('ROLLBACK');throw error}
  }
  saveRecordingSpeakers(id: string, samples: CallSample[]) {
    if (samples.length) this.db.prepare('INSERT INTO recording_speakers (meeting_id,samples) VALUES (?,?)').run(id, JSON.stringify(samples))
  }
  recordingSpeakers(id: string): CallSample[] {
    const names = (value: unknown) => Array.isArray(value) && value.every(name => typeof name === 'string')
    return this.db.prepare('SELECT samples FROM recording_speakers WHERE meeting_id=? ORDER BY rowid').all(id).flatMap(row => {
      // A damaged speaker timeline in a backup must not prevent transcription of its audio.
      try {
        const samples = JSON.parse(String(row.samples))
        return Array.isArray(samples) ? samples.filter(s => s && Number.isFinite(s.ms) && names(s.speaking) && names(s.participants) && (s.me == null || typeof s.me === 'string')) : []
      } catch { return [] }
    })
  }
  clearRecordingSpeakers(id: string) { this.db.prepare('DELETE FROM recording_speakers WHERE meeting_id=?').run(id) }
  transcriptionDraft(id: string): Omit<Segment,'id'>[] {
    return this.db.prepare('SELECT payload FROM transcription_drafts WHERE meeting_id = ? ORDER BY rowid').all(id).flatMap(row => readDraftLines(row.payload))
  }
  addTranscriptionDraft(id: string, segments: Omit<Segment,'id'>[]) {
    this.db.prepare('INSERT INTO transcription_drafts (meeting_id,payload) VALUES (?,?)').run(id,JSON.stringify(segments.map(draftLine)))
  }
  clearTranscriptionDraft(id: string) { this.db.prepare('DELETE FROM transcription_drafts WHERE meeting_id = ?').run(id) }
  commitTranscriptionDraft(id: string) {
    const segments = this.transcriptionDraft(id)
    this.db.exec('BEGIN')
    try {
      this.db.prepare('DELETE FROM segments WHERE meeting_id = ?').run(id)
      const insert = this.db.prepare('INSERT INTO segments (meeting_id,track,start_ms,end_ms,text,speaker,hidden,echo_confident) VALUES (?,?,?,?,?,?,?,?)')
      for (const s of segments) {
        const result=insert.run(id,s.track,s.startMs,s.endMs,s.text,s.speaker,s.hidden?1:0,s.echoConfident?1:0)
        if(s.hidden)this.db.prepare("INSERT INTO segments_fts(segments_fts,rowid,text) VALUES ('delete',?,?)").run(result.lastInsertRowid,s.text)
      }
      this.clearTranscriptionDraft(id)
      // A replacement can keep the same line count, text length and timestamps.
      this.db.prepare("UPDATE library_sources SET signature='' WHERE meeting_id=?").run(id)
      this.updateMeeting(id,{transcriptionAgain:false,transcriptionPending:false,transcriptionDeferred:false,transcriptionState:'done'})
      this.db.exec('COMMIT')
    } catch(error) { this.db.exec('ROLLBACK'); throw error }
  }
  addSegments(segs: Omit<Segment, 'id'>[]) {
    const ins = this.db.prepare('INSERT INTO segments (meeting_id, track, start_ms, end_ms, text, speaker, hidden, echo_confident) VALUES (?, ?, ?, ?, ?, ?, ?, ?)')
    this.db.exec('BEGIN')
    try {
      for (const s of segs) {
        const r = ins.run(s.meetingId, s.track, s.startMs, s.endMs, s.text, segmentSpeaker(s.speaker), s.hidden ? 1 : 0, s.hidden && s.echoConfident ? 1 : 0)
        // a hidden line is not for search
        if (s.hidden) this.db.prepare("INSERT INTO segments_fts(segments_fts, rowid, text) VALUES ('delete', ?, ?)").run(r.lastInsertRowid, s.text)
      }
      this.db.exec('COMMIT')
    } catch (e) { this.db.exec('ROLLBACK'); throw e }
  }
  /** the meeting's lines in order; hidden echo lines left out unless asked for */
  /** last: only the latest lines (the recorder's hover reads a recent tail, however long the meeting runs) */
  segments(meetingId: string, o: { hidden?: boolean; last?: number } = {}): Segment[] {
    const where = o.hidden ? 'meeting_id = ?' : 'meeting_id = ? AND hidden = 0'
    if (o.last) return (this.db.prepare(`SELECT * FROM (SELECT * FROM segments WHERE ${where} ORDER BY start_ms DESC, id DESC LIMIT ?) ORDER BY start_ms, id`).all(meetingId, o.last) as Row[]).map(toSegment)
    return (this.db.prepare(`SELECT * FROM segments WHERE ${where} ORDER BY start_ms, id`).all(meetingId) as Row[]).map(toSegment)
  }
  /** Full saved history establishes legacy colours; new names append even after late attribution. */
  speakerOrder(meetingId: string, arriving?: string | null): string[] {
    const row = this.db.prepare('SELECT speaker_order FROM meetings WHERE id = ?').get(meetingId) as Row | undefined
    if (!row) return []
    const previous = JSON.parse(String(row.speaker_order)) as string[]
    const names = arriving && previous.length ? [arriving] : (this.db.prepare(
      "SELECT speaker FROM segments WHERE meeting_id = ? AND track = 'them' AND speaker IS NOT NULL GROUP BY speaker ORDER BY MIN(start_ms), MIN(id)"
    ).all(meetingId) as Row[]).map(r => String(r.speaker))
    const next = speakerOrder(previous, [...names, arriving].map(speakerName))
    if (next.length !== previous.length) {
      try { this.db.prepare('UPDATE meetings SET speaker_order = ? WHERE id = ?').run(JSON.stringify(next), meetingId) }
      catch (e) { console.warn('Could not save speaker colour order', e); return previous }
    }
    return next
  }
  /** Echo lines found after the meeting: hidden (kept in the store, out of the transcript and search), never deleted */
  hideSegments(ids: number[], confident: number[] = []) {
    if (!ids.length) return
    const get = this.db.prepare('SELECT id, text, hidden FROM segments WHERE id = ?'), up = this.db.prepare('UPDATE segments SET hidden = 1, echo_confident = ? WHERE id = ?')
    this.db.exec('BEGIN')
    try {
      for (const id of ids) {
        const r = get.get(id) as Row | undefined
        if (!r || Number(r.hidden) === 1) continue
        up.run(confident.includes(id) ? 1 : 0, id)
        this.db.prepare("INSERT INTO segments_fts(segments_fts, rowid, text) VALUES ('delete', ?, ?)").run(id, String(r.text))
      }
      this.db.exec('COMMIT')
    } catch (e) { this.db.exec('ROLLBACK'); throw e }
  }
  /** The person wants the hidden lines back: all of a meeting's, or the ones given */
  showSegments(meetingId: string, ids?: number[]) {
    const rows = (this.db.prepare('SELECT id, text FROM segments WHERE meeting_id = ? AND hidden = 1').all(meetingId) as Row[]).filter((r) => !ids || ids.includes(Number(r.id)))
    if (!rows.length) return
    this.db.exec('BEGIN')
    try {
      for (const r of rows) {
        this.db.prepare('UPDATE segments SET hidden = 0, echo_confident = 0 WHERE id = ?').run(Number(r.id))
        this.db.prepare('INSERT INTO segments_fts(rowid, text) VALUES (?, ?)').run(Number(r.id), String(r.text))
      }
      this.db.exec('COMMIT')
    } catch (e) { this.db.exec('ROLLBACK'); throw e }
  }

  /** The language of the most recent meeting that has one (Apple's speech starts out listening in it) */
  lastLanguage(): string | null {
    const r = this.db.prepare('SELECT language FROM meetings WHERE language IS NOT NULL ORDER BY started_at DESC LIMIT 1').get() as Row | undefined
    return r?.language == null ? null : String(r.language)
  }

  /** Lines found to be echoes once the meeting is over (the mic's copy of the other side): gone, from search too (the fts trigger) */
  deleteSegments(ids: number[]) {
    if (!ids.length) return
    const del = this.db.prepare('DELETE FROM segments WHERE id = ?')
    this.db.exec('BEGIN')
    try {
      for (const id of ids) del.run(id)
      this.db.exec('COMMIT')
    } catch (e) { this.db.exec('ROLLBACK'); throw e }
  }

  /** Who said each line, for the lines given (names from the call, settled after the meeting). */
  setSegmentSpeakers(list: Array<{ id: number; speaker: string | null }>) {
    const up = this.db.prepare('UPDATE segments SET speaker = ? WHERE id = ?')
    this.db.exec('BEGIN')
    try {
      for (const s of list) up.run(segmentSpeaker(s.speaker), s.id)
      this.db.exec('COMMIT')
    } catch (e) { this.db.exec('ROLLBACK'); throw e }
  }

  /** edited: the person changed the enhanced notes since they were written */
  notes(meetingId: string): Notes {
    const r = this.db.prepare('SELECT mine, enhanced, edited FROM notes WHERE meeting_id = ?').get(meetingId) as Row | undefined
    return r ? { mine: String(r.mine), enhanced: r.enhanced == null ? null : String(r.enhanced), edited: Number(r.edited) === 1 } : { mine: '', enhanced: null, edited: false }
  }
  setNotes(meetingId: string, patch: Partial<Notes>) {
    const cur = this.notes(meetingId)
    const mine = patch.mine ?? cur.mine
    const enhanced = patch.enhanced === undefined ? cur.enhanced : patch.enhanced
    const edited = patch.edited ?? cur.edited
    this.db.prepare('INSERT INTO notes (meeting_id, mine, enhanced, edited) VALUES (?, ?, ?, ?) ON CONFLICT(meeting_id) DO UPDATE SET mine = excluded.mine, enhanced = excluded.enhanced, edited = excluded.edited')
      .run(meetingId, mine, enhanced, edited ? 1 : 0)
  }

  /** Who was at the meeting when the enhanced notes were last written (null: not recorded) */
  writtenWith(meetingId: string): string | null {
    const r = this.db.prepare('SELECT written_with FROM notes WHERE meeting_id = ?').get(meetingId) as Row | undefined
    return r?.written_with == null ? null : String(r.written_with)
  }
  setWrittenWith(meetingId: string, people: string) {
    this.db.prepare('UPDATE notes SET written_with = ? WHERE meeting_id = ?').run(people, meetingId)
  }
  attendeeNoticeDismissed(meetingId: string, people: string): boolean {
    return !!this.db.prepare('SELECT 1 FROM meetings WHERE id = ? AND dismissed_attendees = ?').get(meetingId, people)
  }
  setDismissedAttendees(meetingId: string, people: string) {
    this.db.prepare('UPDATE meetings SET dismissed_attendees = ? WHERE id = ?').run(people, meetingId)
  }

  /** Resume managed jobs; legacy partial recordings wait for an explicit Continue. */
  untranscribedMeetings(): Meeting[] {
    return (this.db.prepare(`SELECT * FROM meetings m WHERE state IN ('stopped', 'done') AND trashed_at IS NULL AND transcription_pending = 1
      AND (transcription_state IS NULL OR transcription_state NOT IN ('manual','stopped','error','preparing')) AND (transcription_state IS NOT NULL OR transcription_deferred=1 OR source='audio-file' OR NOT EXISTS (SELECT 1 FROM segments s WHERE s.meeting_id=m.id)) ORDER BY started_at`).all() as Row[]).map(r => this.readMeeting(r))
  }

  /** Stopped meetings with no enhanced notes: a quit or crash came before they were written */
  unenhancedMeetings(): Meeting[] {
    return (this.db.prepare(`SELECT * FROM meetings m WHERE state = 'stopped' AND trashed_at IS NULL
      AND NOT EXISTS (SELECT 1 FROM notes n WHERE n.meeting_id = m.id AND n.enhanced IS NOT NULL) ORDER BY started_at`).all() as Row[]).map(r => this.readMeeting(r))
  }

  /** Past meetings for the home screen, newest first, a page at a time: before is the last card of the page before */
  meetingCards({ before, limit, folder, ids }: { ids?: string[]; before?: { at: number; id: string }; limit: number; /** only the meetings in this folder */ folder?: string }): MeetingCard[] {
    const cols = `m.*, substr(n.mine, 1, 600) AS n_mine, substr(n.enhanced, 1, 600) AS n_enhanced,
      (SELECT json_group_array(json_object('id', id, 'name', name, 'icon', icon, 'color', color)) FROM
        (SELECT f.id, f.name, f.icon, f.color FROM folders f JOIN folder_meetings fm ON fm.folder_id = f.id
          WHERE fm.meeting_id = m.id ORDER BY f.name COLLATE NOCASE, f.created_at)) AS card_folders`
    const from = `FROM meetings m LEFT JOIN notes n ON n.meeting_id = m.id${folder == null ? '' : ' JOIN folder_meetings sm ON sm.meeting_id = m.id AND sm.folder_id = ?'} WHERE m.trashed_at IS NULL
      ${ids ? 'AND m.id IN (SELECT value FROM json_each(?))' : ''}`
    const sp = [...(folder == null ? [] : [folder]), ...(ids ? [JSON.stringify(ids)] : [])]
    const rows = before == null
      ? this.db.prepare(`SELECT ${cols} ${from} ORDER BY m.started_at DESC, m.id DESC LIMIT ?`).all(...sp, limit)
      : this.db.prepare(`SELECT ${cols} ${from} AND (m.started_at < ? OR (m.started_at = ? AND m.id < ?)) ORDER BY m.started_at DESC, m.id DESC LIMIT ?`)
        .all(...sp, before.at, before.at, before.id, limit)
    return (rows as Row[]).map((r) => ({
      ...this.readMeeting(r),
      folders: (JSON.parse(String(r.card_folders)) as Row[]).map(f => ({ id: String(f.id), name: String(f.name), ...folderAppearance(f.icon, f.color) })),
      preview: previewOf(r.n_enhanced == null ? null : String(r.n_enhanced), r.n_mine == null ? '' : String(r.n_mine)),
    }))
  }
  /** The first words of a meeting's notes as plain text (enhanced when written, else the person's own) */
  preview(meetingId: string): string {
    const n = this.notes(meetingId)
    return previewOf(n.enhanced, n.mine)
  }

  searchPeople(): Person[] {
    const rows = this.db.prepare('SELECT attendees FROM meetings WHERE trashed_at IS NULL ORDER BY started_at DESC, id DESC').all()
    const attendees = uniqueSearchPeople(rows.flatMap(r => JSON.parse(String(r.attendees)) as Person[]))
    return resolvePeople(this.db, attendees)
      .filter(p => p.name.trim() || p.email?.trim())
  }

  /** Each word can match a different field; dates and folder scope always filter the meeting itself. */
  search(q: string, limit: number, folder?: string, options: SearchOptions = {}): SearchHit[] {
    return this.searchPage(q, limit, folder, options).hits
  }

  searchPage(q: string, limit: number, folder?: string, options: SearchOptions & Omit<MeetingSearch, 'text'> = {}, browse = false) {
    const folders = options.folders?.length ? options.folders : folder ? [folder] : []
    if (browse && !q.trim() && !options.people?.length && !options.companies?.length) {
      const where = 'FROM meetings WHERE trashed_at IS NULL'
        + (folders.length ? ' AND id IN (SELECT meeting_id FROM folder_meetings WHERE folder_id IN (SELECT value FROM json_each(?)))' : '')
        + (options.date ? ' AND started_at >= ? AND started_at < ?' : '')
      const args = [...(folders.length ? [JSON.stringify(folders)] : []), ...(options.date ? [options.date.start, options.date.end] : [])]
      const total = Number(this.db.prepare('SELECT count(*) AS n ' + where).get(...args)!.n)
      const rows = this.db.prepare('SELECT id ' + where + ' ORDER BY started_at DESC, id DESC LIMIT ? OFFSET ?')
        .all(...args, limit, options.offset ?? 0)
      return { hits: rows.map(r => hitOf(String(r.id), [])), total }
    }
    const { meetingCounts, resolve } = searchPeopleIndex(this.db)
    const parsedPeople = options.field ? { text: q, matches: [] } : matchSearchPeople(q, [...meetingCounts.keys()], options.people, options)
    const people = [...(options.people ?? []), ...parsedPeople.matches.map(m => m.person)].map(resolve)
    const parsed = options.field ? { words: searchWords(q), date: undefined } : parseSearchQuery(parsedPeople.text, options)
    const { words } = parsed
    const date = options.date && parsed.date
      ? { start: Math.max(options.date.start, parsed.date.start), end: Math.min(options.date.end, parsed.date.end) }
      : options.date ?? parsed.date
    if (!words.length && !date && !people.length && !options.companies?.length) return { hits: [], total: 0 }
    const inScope = (col: string) => notTrashed(col)
      + (!folders.length ? '' : ` AND ${col} IN (SELECT meeting_id FROM folder_meetings WHERE folder_id IN (SELECT value FROM json_each(?)))`)
      + (date ? ` AND ${col} IN (SELECT id FROM meetings WHERE started_at >= ? AND started_at < ?)` : '')
    const args = [...(folders.length ? [JSON.stringify(folders)] : []), ...(date ? [date.start, date.end] : [])]
    const rows = this.db.prepare(`SELECT id, title, attendees,
      (SELECT group_concat(f.name, char(10)) FROM folders f JOIN folder_meetings fm ON fm.folder_id = f.id WHERE fm.meeting_id = meetings.id) AS folders
      FROM meetings WHERE 1${inScope('id')} ORDER BY started_at DESC, id DESC`).all(...args) as Row[]
    const tokens = (text: string) => text.toLocaleLowerCase().split(/[^\p{L}\p{N}]+/u).filter(Boolean)
    const score = (tokens: string[], word: string, prefix: boolean, value: number, fuzzy = true) => {
      if (tokens.some(w => CJK.test(word) ? w.includes(word) : w === word || (prefix && w.startsWith(word)))) return value
      return fuzzy && tokens.some(w => oneEdit(word, w)) ? value - 1 : 0
    }
    const content = [
      { field: 'mine', table: 'notes', column: 'mine', index: 0 },
      { field: 'summary', table: 'notes', column: 'enhanced', index: 1 },
      { field: 'transcript', table: 'segments', column: 'text', index: 0 },
    ] as const
    type Source = typeof content[number]
    type Passage = { source: Source; term: string; pairs?: string[] }
    const found = new Map<string, { scores: number[]; tier: number; passage?: Passage }>()
    for (const row of rows) {
      const guests = (JSON.parse(String(row.attendees)) as Person[]).filter(p => !isRoom(p)).map(resolve)
      const withPeople = people.every(p => guests.includes(p))
      if (!withPeople || options.companies?.length && !guests.some(p => options.companies!.includes(companyDomain(p)))) continue
      const title = tokens(String(row.title))
      const attendees = tokens(guests.map(p => `${p.name} ${p.email ?? ''}`).join(' '))
      const folders = tokens(String(row.folders ?? ''))
      const scores = words.map((w, i) => {
        const prefix = i === words.length - 1
        const titleScore = score(title, w, prefix, 40)
        if (options.field) return options.field === 'title' ? titleScore : 0
        return Math.max(titleScore, score(attendees, w, prefix, 30), score(folders, w, prefix, 30, false))
      })
      const allIn = (field: string[]) => words.length && words.every((w, i) => score(field, w, i === words.length - 1, 1, false))
      const tier = !options.field || options.field === 'title' ? allIn(title) ? 0 : allIn(attendees) ? 1 : 2 : 2
      found.set(String(row.id), { scores, tier })
    }
    // Collect matching IDs first. Only the requested page needs snippet text or hydrated meeting cards.
    const sourceSql = (source: Source, pairs?: string[]) => {
      const { table, column } = source
      const fts = table + '_fts'
      const visible = table === 'segments' ? ' AND r.hidden = 0' : ''
      return pairs ? `FROM ${table} r WHERE ${pairs.map(() => `instr(r.${column}, ?) > 0`).join(' AND ')}${visible}`
        : `FROM ${fts} JOIN ${table} r ON r.id = ${fts}.rowid WHERE ${fts} MATCH ?${visible}`
    }
    words.forEach((word, i) => {
      for (const source of content) {
        if (options.field && options.field !== source.field) continue
        const term = `${source.column}: "${word}"${i === words.length - 1 ? '*' : ''}`
        const collect = (pairs?: string[]) => {
          const ids = this.db.prepare(`SELECT DISTINCT r.meeting_id ${sourceSql(source, pairs)}${inScope('r.meeting_id')}`)
          for (const r of ids.iterate(...(pairs ?? [term]), ...args)) {
            const hit = found.get(String(r.meeting_id))
            if (!hit) continue
            const value = source.field === 'transcript' ? 10 : 20
            hit.scores[i] = Math.max(hit.scores[i], value)
            if (!hit.passage || hit.passage.source.field === 'transcript' && value > 10) hit.passage = { source, term, pairs }
          }
        }
        collect()
        if (CJK.test(word)) collect(pairsOf([word]))
      }
    })
    const matches = [...found].filter(([, hit]) => hit.scores.every(s => s > 0))
    // The metadata scan supplies newest first (then ID) within each stable tier.
    if (!options.newest) matches.sort((a, b) => a[1].tier - b[1].tier)
    const start = options.offset ?? 0
    const hits = matches.slice(start, start + limit).map(([id, { scores, passage }]) => {
      let parts: SnippetPart[] = []
      if (passage) {
        const { source, term, pairs } = passage
        const snippet = pairs ? `r.${source.column}` : `highlight(${source.table}_fts, ${source.index}, '${OPEN}', '${CLOSE}')`
        const order = pairs ? 'r.id' : `${source.table}_fts.rank, r.id`
        const row = this.db.prepare(`SELECT ${snippet} AS snippet ${sourceSql(source, pairs)} AND r.meeting_id = ? ORDER BY ${order} LIMIT 1`)
          .get(...(pairs ?? [term]), id)
        if (row) parts = pairs ? around(String(row.snippet), pairs) : partsOf(String(row.snippet))
      }
      return { ...hitOf(id, parts), confident: scores.every(s => s >= 29), snippetField: passage?.source.field }
    })
    return { hits, total: matches.length }
  }

  /**
   * The meeting's lines with any of the question's words, best match first (chat: the turns that matter when the
   * whole transcript doesn't fit). Any word, not all: a question says much more than the line it is about.
   * Chinese and Japanese have NOFOLDERS_P, so the search can't see their words: lines sharing pairs of their
   * characters come after, most pairs first.
   */
  segmentHits(meetingId: string, question: string, limit = 200, speakers: string[] = []): number[] {
    const words = [...new Set(question.toLowerCase().split(/[^\p{L}\p{N}]+/u).filter((w) => w.length > 1 || CJK.test(w)))]
    const bySpeaker = speakers.length ? ` AND s.speaker IN (${speakers.map(() => '?').join(',')})` : ''
    if (!words.length) return speakers.length ? (this.db.prepare(`SELECT s.id FROM segments s WHERE s.meeting_id = ? AND s.hidden = 0${bySpeaker} ORDER BY s.start_ms, s.id LIMIT ?`).all(meetingId, ...speakers, limit) as Row[]).map(r => Number(r.id)) : []
    const found = (this.db.prepare(`SELECT s.id AS id FROM segments_fts JOIN segments s ON s.id = segments_fts.rowid
      WHERE segments_fts MATCH ? AND s.meeting_id = ? AND s.hidden = 0${bySpeaker} ORDER BY segments_fts.rank LIMIT ?`).all(words.map((w) => `"${w}"`).join(' OR '), meetingId, ...speakers, limit) as Row[])
      .map((r) => Number(r.id))
    const runs = question.match(CJK_RUNS) ?? []
    if (!runs.length) return found
    const pairs = pairsOf(runs)
    const seen = new Set(found)
    const scored = (this.db.prepare(`SELECT s.id, s.text FROM segments s WHERE s.meeting_id = ? AND s.hidden = 0${bySpeaker}`).all(meetingId, ...speakers) as Row[])
      .map((r) => ({ id: Number(r.id), n: pairs.filter((p) => String(r.text).includes(p)).length }))
      .filter((x) => x.n && !seen.has(x.id)).sort((a, b) => b.n - a.n)
    return [...found, ...scored.map((x) => x.id)].slice(0, limit)
  }

  /** A meeting's chat: each question and its answer, oldest first; stopped: the person stopped it partway */
  chatTurns(meetingId: string): Array<{ id: number; question: string; answer: string; stopped: boolean }> {
    return (this.db.prepare('SELECT id, question, answer, stopped FROM chat_turns WHERE meeting_id = ? ORDER BY id').all(meetingId) as Row[])
      .map((r) => ({ id: Number(r.id), question: String(r.question), answer: String(r.answer), stopped: Number(r.stopped) === 1 }))
  }
  addChatTurn(meetingId: string, question: string): number {
    return Number(this.db.prepare('INSERT INTO chat_turns (meeting_id, question) VALUES (?, ?)').run(meetingId, question).lastInsertRowid)
  }
  setChatAnswer(id: number, answer: string, stopped = false) { this.db.prepare('UPDATE chat_turns SET answer = ?, stopped = ? WHERE id = ?').run(answer, stopped ? 1 : 0, id) }
  deleteChatTurn(id: number) { this.db.prepare('DELETE FROM chat_turns WHERE id = ?').run(id) }
  clearChat(meetingId: string) { this.db.prepare('DELETE FROM chat_turns WHERE meeting_id = ?').run(meetingId) }

  /** The chosen order, or alphabetical until the first reorder. */
  folders(): Folder[] {
    return (this.db.prepare(`SELECT ${FOLDER_COLS} FROM folders sp ORDER BY sp.position IS NULL, sp.position, sp.name COLLATE NOCASE, sp.created_at`).all() as Row[]).map(toFolder)
  }
  reorderFolders(ids: string[]): boolean {
    const current = this.folders().map(f => f.id)
    const chosen = new Set(ids)
    if (ids.length !== current.length || chosen.size !== ids.length || current.some(id => !chosen.has(id))) return false
    const set = this.db.prepare('UPDATE folders SET position = ? WHERE id = ?')
    this.db.exec('BEGIN')
    try {
      ids.forEach((id, position) => set.run(position, id))
      this.db.exec('COMMIT')
    } catch (e) { this.db.exec('ROLLBACK'); throw e }
    return true
  }
  folder(id: string): Folder | undefined {
    const r = this.db.prepare(`SELECT ${FOLDER_COLS} FROM folders sp WHERE sp.id = ?`).get(id) as Row | undefined
    return r ? toFolder(r) : undefined
  }
  createFolder(name: string, appearance: FolderAppearance = DEFAULT_FOLDER_APPEARANCE): Folder {
    const s = { id: randomUUID(), name: folderName(name), createdAt: Date.now(), count: 0, icon: appearance.icon, color: appearance.color }
    this.db.prepare('INSERT INTO folders (id, name, created_at, icon, color, position) VALUES (?, ?, ?, ?, ?, (SELECT MAX(position) + 1 FROM folders))').run(s.id, s.name, s.createdAt, s.icon, s.color)
    return s
  }
  setFolderAppearance(id: string, appearance: FolderAppearance) {
    this.db.prepare('UPDATE folders SET icon = ?, color = ? WHERE id = ?').run(appearance.icon, appearance.color, id)
  }
  /** a blank name keeps the one it had */
  renameFolder(id: string, name: string) {
    const n = folderName(name)
    if (n) this.db.prepare('UPDATE folders SET name = ? WHERE id = ?').run(n, id)
  }
  /** The folder goes; its meetings stay where they are (only the links go, by ON DELETE CASCADE) */
  deleteFolder(id: string) { this.db.prepare('DELETE FROM folders WHERE id = ?').run(id) }
  folderMeetingChoices(folderId: string) {
    const rows = this.db.prepare(`SELECT m.id, m.title, m.started_at, fm.folder_id FROM meetings m
      LEFT JOIN folder_meetings fm ON fm.meeting_id = m.id AND fm.folder_id = ?
      WHERE m.trashed_at IS NULL ORDER BY m.started_at DESC, m.id DESC`).all(folderId)
    return rows.map(row => ({ id: String(row.id), title: String(row.title), startedAt: Number(row.started_at), inFolder: row.folder_id != null }))
  }
  addMeetingsToFolder(folderId: string, ids: string[]): boolean {
    return this.writeAtomically(() => {
      const available = this.db.prepare('SELECT 1 FROM meetings WHERE id = ? AND trashed_at IS NULL')
      const selected = [...new Set(ids)]
      if (!selected.length || selected.some(id => !available.get(id))) return false
      for (const id of selected) this.addToFolder(folderId, id)
      return true
    })
  }
  /** in a folder already: nothing changes */
  addToFolder(folderId: string, meetingId: string) {
    this.writeAtomically(() => {
      this.db.prepare('INSERT OR IGNORE INTO folder_meetings (folder_id, meeting_id, added_at) VALUES (?, ?, ?)').run(folderId, meetingId, Date.now())
      this.db.prepare("UPDATE meetings SET suggestion_state = CASE WHEN suggested_folder_id = ? THEN 'accepted' ELSE 'dismissed' END WHERE id = ? AND (suggestion_state IS NULL OR suggestion_state = 'pending')").run(folderId, meetingId)
    })
  }
  folderSuggestion(id: string): FolderSuggestionRecord {
    const r = this.db.prepare('SELECT suggested_folder_id, suggestion_state, suggestion_confidence, suggestion_attempt FROM meetings WHERE id = ?').get(id) as Row | undefined
    return { folderId: r?.suggested_folder_id == null ? null : String(r.suggested_folder_id), state: (r?.suggestion_state ?? null) as FolderSuggestionRecord['state'], confidence: r?.suggestion_confidence == null ? null : Number(r.suggestion_confidence), attempted: r?.suggestion_attempt == null ? null : String(r.suggestion_attempt) }
  }
  saveFolderSuggestion(id: string, result: { folderId: string | null; confidence: number | null }, attempt: string) {
    this.db.prepare('UPDATE meetings SET suggested_folder_id = ?, suggestion_state = ?, suggestion_confidence = ?, suggestion_attempt = ? WHERE id = ? AND suggestion_state IS NULL')
      .run(result.folderId, result.folderId ? 'pending' : null, result.confidence, attempt, id)
  }
  dismissFolderSuggestion(id: string) {
    this.db.prepare("UPDATE meetings SET suggestion_state = 'dismissed' WHERE id = ? AND (suggestion_state IS NULL OR suggestion_state = 'pending')").run(id)
  }
  removeFromFolder(folderId: string, meetingId: string) { this.db.prepare('DELETE FROM folder_meetings WHERE folder_id = ? AND meeting_id = ?').run(folderId, meetingId) }
  /** the folders a meeting is in, by name */
  foldersOf(meetingId: string): Folder[] {
    return (this.db.prepare(`SELECT ${FOLDER_COLS} FROM folders sp JOIN folder_meetings l ON l.folder_id = sp.id WHERE l.meeting_id = ? ORDER BY sp.name COLLATE NOCASE, sp.created_at`).all(meetingId) as Row[]).map(toFolder)
  }
  /** The meetings in a folder, newest first: what a question about the whole folder would read */
  folderMeetingIds(folderId: string): string[] {
    return (this.db.prepare('SELECT m.id FROM meetings m JOIN folder_meetings l ON l.meeting_id = m.id WHERE l.folder_id = ? AND m.trashed_at IS NULL ORDER BY m.started_at DESC, m.id DESC').all(folderId) as Row[]).map((r) => String(r.id))
  }

  /** After a crash or quit mid-recording: those meetings are stopped, not still recording. */
  markInterrupted(): number {
    return Number(this.db.prepare("UPDATE meetings SET state = 'stopped' WHERE state = 'recording'").run().changes)
  }
}

export function openStore(file: string, openDb?: DbFactory): Store { return new Store(file, openDb) }
