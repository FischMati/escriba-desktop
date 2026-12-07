import { describe, expect, it } from 'vitest'
import { docToMd, mdToDoc, type PMNode } from '../src/shared/markdown'

const T = { tables: true }
const cell = (type: string, text: string): PMNode => ({ type, content: [text ? { type: 'paragraph', content: [{ type: 'text', text }] } : { type: 'paragraph' }] })

describe('Markdown tables in notes', () => {
  const md = ['| Region | Q3 | Q4 |', '| --- | --- | --- |', '| EMEA | 1.2 | 1.4 |', '| US | 3 | 3.1 |'].join('\n')

  it('a table becomes a table with a header row', () => {
    const doc = mdToDoc(md, T)
    expect(doc.content).toHaveLength(1)
    const [head, ...rows] = doc.content![0].content!
    expect(doc.content![0].type).toBe('table')
    expect(head).toEqual({ type: 'tableRow', content: ['Region', 'Q3', 'Q4'].map(t => cell('tableHeader', t)) })
    expect(rows[1]).toEqual({ type: 'tableRow', content: ['US', '3', '3.1'].map(t => cell('tableCell', t)) })
  })

  it('comes back as the same Markdown', () => {
    expect(docToMd(mdToDoc(md, T))).toBe(md)
  })

  it('keeps the text around it, and marks inside cells', () => {
    const src = ['## Numbers', '', '| Who | Note |', '|:---|---:|', '| **Ana** | owns [the deck](https://x.co) |', '', 'After the table']
    const doc = mdToDoc(src.join('\n'), T)
    expect(doc.content!.map(b => b.type)).toEqual(['heading', 'paragraph', 'table', 'paragraph', 'paragraph'])
    const ana = doc.content![2].content![1].content![0].content![0].content![0]
    expect(ana).toEqual({ type: 'text', text: 'Ana', marks: [{ type: 'bold' }] })
    expect(docToMd(doc)).toBe(['## Numbers', '', '| Who | Note |', '| --- | --- |', '| **Ana** | owns [the deck](https://x.co) |', '', 'After the table'].join('\n'))
  })

  it('a pipe inside a cell survives the round trip', () => {
    const src = ['| Cmd | Means |', '| --- | --- |', '| a \\| b | either |'].join('\n')
    const doc = mdToDoc(src, T)
    expect(doc.content![0].content![1].content![0]).toEqual(cell('tableCell', 'a | b'))
    expect(docToMd(doc)).toBe(src)
  })

  it('short rows are filled out to the header width, and rows without outer pipes still count', () => {
    const doc = mdToDoc(['A | B', '--- | ---', 'only one |', 'not a row'].join('\n'), T)
    expect(doc.content!.map(b => b.type)).toEqual(['table', 'paragraph'])
    expect(doc.content![0].content![1]).toEqual({ type: 'tableRow', content: [cell('tableCell', 'only one'), cell('tableCell', '')] })
  })

  it('pipes without a separator line stay plain text', () => {
    expect(mdToDoc('a | b\nc | d', T).content!.map(b => b.type)).toEqual(['paragraph', 'paragraph'])
  })

  it('other readers (chat, search, export) keep tables as text unless they ask for them', () => {
    expect(mdToDoc(md).content!.every(b => b.type === 'paragraph')).toBe(true)
  })

  it('while a table streams in, its header shows as text until the separator arrives', () => {
    expect(mdToDoc('| A | B |\n| -', { ...T, streaming: true }).content![0].type).toBe('paragraph')
    expect(mdToDoc('| A | B |\n| --- | --- |\n| 1', { ...T, streaming: true }).content![0].type).toBe('table')
  })
})
