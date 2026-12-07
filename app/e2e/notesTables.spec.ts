import { openFromCorner } from './cornerNavigation'
import { _electron as electron, expect, test, type ElectronApplication } from '@playwright/test'
import { spawn } from 'node:child_process'
import { mkdtempSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'

const main = join(import.meta.dirname, '../out/main/index.js')
const helper = join(import.meta.dirname, '../resources/bin/yogurt-mcp')
const fake = <T>(app: ElectronApplication, fn: string, arg?: unknown): Promise<T> =>
  app.evaluate((_e, [fn, arg]) => (globalThis as unknown as Record<string, Record<string, (a?: unknown) => unknown>>).__fake__[fn as string](arg), [fn, arg] as const) as Promise<T>

/** an AI app talking MCP to yogurt-mcp, one JSON message a line */
function aiApp(userData: string) {
  const child = spawn(helper, [], { env: { ...process.env, YOGURT_USER_DATA: userData, YOGURT_MCP_NO_LAUNCH: '1' } })
  const replies = new Map<number, { result: { content?: Array<{ text: string }>; isError?: boolean } }>()
  let buf = '', next = 1
  child.stdout.setEncoding('utf8')
  child.stdout.on('data', (d: string) => { buf += d; let i; while ((i = buf.indexOf('\n')) >= 0) { const m = JSON.parse(buf.slice(0, i)); replies.set(m.id, m); buf = buf.slice(i + 1) } })
  const ask = async (method: string, params?: unknown) => {
    const id = next++
    child.stdin.write(JSON.stringify({ jsonrpc: '2.0', id, method, params }) + '\n')
    await expect.poll(() => replies.has(id)).toBe(true)
    return replies.get(id)!
  }
  const tool = async (name: string, args: Record<string, unknown> = {}) => {
    const r = await ask('tools/call', { name, arguments: args })
    return { text: r.result.content!.map((c) => c.text).join('\n'), isError: !!r.result.isError }
  }
  return { ask, tool, close: () => child.stdin.end() }
}

const TABLE = ['## Numbers', '', '| Region | Q3 | Q4 |', '| --- | --- | --- |', '| EMEA | 1.2 | 1.4 |', '| US | 3 | 3.1 |', '', 'Next: send the deck.'].join('\n')

test('a Markdown table in My notes shows as a table: written over MCP, pasted, and edited back to Markdown', async ({}, info) => {
  const userData = mkdtempSync(join(tmpdir(), 'yogurt-tables-'))
  const app = await electron.launch({ args: [main], env: { ...process.env, YOGURT_FAKE: '1', YOGURT_BACKGROUND: '1', YOGURT_USER_DATA: userData } })
  let ai: ReturnType<typeof aiApp> | undefined
  try {
    const page = await app.firstWindow()
    await expect(page.getByTestId('home')).toBeVisible()
    // the helper only talks to a running Yogurt: start it once the app is up
    ai = aiApp(userData)
    await (await app.browserWindow(page)).evaluate(w => w.setContentSize(1200, 850))
    await fake(app, 'manyMeetings', { n: 2, clean: true })
    await ai!.ask('initialize', { protocolVersion: '2025-06-18', capabilities: {}, clientInfo: { name: 'Test client', version: '1' } })
    await openFromCorner(page, 'settings-open', 'connections')
    await page.getByTestId('ai-apps-toggle').click()
    await page.getByTestId('ai-apps-changes-toggle').click()
    await expect(page.getByTestId('ai-apps-changes-toggle')).toHaveAttribute('aria-checked', 'true')
    const [first, second] = JSON.parse((await ai!.tool('list_meetings')).text) as Array<{ id: string }>

    // 1. an AI app writes a briefing with a table
    const wrote = await ai!.tool('set_my_notes', { id: first.id, markdown: TABLE })
    expect(wrote.isError).toBe(false)
    await page.keyboard.press('Escape')
    await page.evaluate(id => window.yogurt.nav.go(`/note/${id}`), first.id)
    await page.getByTestId('note-notes-tab').click()
    const notes = page.getByTestId('note-mine')
    await expect(notes.locator('table th')).toHaveText(['Region', 'Q3', 'Q4'])
    await expect(notes.locator('table tr').nth(2).locator('td')).toHaveText(['US', '3', '3.1'])
    await expect(notes).not.toContainText('| ---')
    // screenshots once the panel's fade-in is over, so they show the table as people see it
    const settled = () => page.evaluate(() => Promise.all(document.getAnimations().filter(a => a.effect?.getTiming().iterations !== Infinity).map(a => a.finished.catch(() => {}))))
    for (const theme of ['light', 'dark'] as const) {
      await page.emulateMedia({ colorScheme: theme })
      await settled()
      await page.screenshot({ path: info.outputPath(`mcp-table-${theme}.png`) })
    }
    await page.emulateMedia({ colorScheme: 'light' })

    // 2. editing a cell saves Markdown that is still a table (the round trip)
    await notes.locator('table td').filter({ hasText: '3.1' }).click()
    await page.keyboard.press('End')
    await page.keyboard.type('5')
    await expect(page.getByTestId('note-save-status')).toHaveAttribute('data-state', 'saved')
    await expect.poll(async () => JSON.parse((await ai!.tool('get_meeting', { id: first.id })).text).myNotes)
      .toBe(TABLE.replace('| US | 3 | 3.1 |', '| US | 3 | 3.15 |'))

    // 3. pasting Markdown text with a table into another meeting's notes
    await page.evaluate(id => window.yogurt.nav.go(`/note/${id}`), second.id)
    await page.getByTestId('note-notes-tab').click()
    await notes.click()
    await notes.evaluate((el, text) => {
      const data = new DataTransfer()
      data.setData('text/plain', text)
      el.dispatchEvent(new ClipboardEvent('paste', { clipboardData: data, bubbles: true, cancelable: true }))
    }, TABLE)
    await expect(notes.locator('table th')).toHaveText(['Region', 'Q3', 'Q4'])
    await expect(notes.locator('h2')).toHaveText('Numbers')
    await expect(page.getByTestId('note-save-status')).toHaveAttribute('data-state', 'saved')
    await expect.poll(async () => JSON.parse((await ai!.tool('get_meeting', { id: second.id })).text).myNotes).toContain('| Region | Q3 | Q4 |\n| --- | --- | --- |')
    await settled()
    await page.screenshot({ path: info.outputPath('pasted-table.png') })
  } finally { ai?.close(); await app.close() }
})
