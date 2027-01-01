import { readFileSync, readdirSync } from 'node:fs'
import { basename, dirname, join, normalize } from 'node:path/posix'
import { marked } from 'marked'

export const repo = 'https://github.com/xiaoland/velune'
export const releases = repo + '/releases'
export const escape = s => s.replaceAll('&', '&amp;').replaceAll('"', '&quot;').replaceAll('<', '&lt;').replaceAll('>', '&gt;')

function slug(name) {
  if (name === 'index') return 'guides/'
  if (name === 'get-started' || name === 'mobile') return name + '/'
  return 'guides/' + name + '/'
}

function anchor(text) {
  return text.toLowerCase().replace(/[^\p{L}\p{N} _-]/gu, '').replaceAll(' ', '-')
}

export function pages(zh) {
  const lang = zh ? 'zh' : 'en'
  const base = zh ? '/zh/' : '/'
  const dir = 'docs/manual' + (zh ? '' : '/en')
  const chapters = readdirSync('../' + dir).filter(file => file.endsWith('.md'))
  const result = {}
  for (const file of ['docs/site/' + lang + '.md', ...chapters.map(name => dir + '/' + name)]) {
    const path = file.startsWith('docs/site/') ? '' : slug(basename(file, '.md'))
    const source = readFileSync('../' + file, 'utf8').trim()
    const [first, ...rest] = source.split('\n')
    if (!first.startsWith('# ')) throw Error('Missing title in ' + file)
    const heading = escape(first.slice(2))
    const sections = []
    function render(text) {
      return marked.parse(text, {
        walkTokens(token) {
          if (token.type === 'html') throw Error('Unexpected HTML in ' + file + ': ' + token.raw)
          if (token.type !== 'link' && token.type !== 'image') return
          if (/^(https?:|#)/.test(token.href)) return
          const [relative, hash] = token.href.split('#')
          const target = normalize(join(dirname(file), relative))
          if (!/^(docs|examples)\//.test(target)) throw Error('Invalid link ' + target)
          if (dirname(target) === dir && target.endsWith('.md')) {
            token.href = base + slug(basename(target, '.md'))
          } else {
            const type = target.endsWith('/') || !basename(target).includes('.') ? 'tree' : 'blob'
            token.href = repo + '/' + type + '/develop/' + target
          }
          if (hash) token.href += '#' + hash
        },
        renderer: Object.assign(new marked.Renderer(), {
          heading({ tokens, depth, text }) {
            const id = anchor(text)
            if (depth === 2) sections.push([id, escape(text)])
            return '<h' + depth + ' id="' + id + '">' + this.parser.parseInline(tokens) + '</h' + depth + '>\n'
          },
        }),
      }).replaceAll('<table>', '<div class="table" tabindex="0"><table>').replaceAll('</table>', '</table></div>')
    }
    const html = render(rest.join('\n'))
    const description = html.match(/<p>(.*?)<\/p>/s)?.[1]?.replace(/<[^>]*>/g, '').slice(0, 194)
    if (!description) throw Error('Missing summary in ' + file)
    const title = path ? heading + ' | Velune' : zh
      ? 'Velune · Codex、Claude Code、Pi 和 ACP 编程 Agent 工作区'
      : 'Velune · A native workspace for Codex, Claude Code, Pi and ACP agents'
    result[path] = { file, title, heading, description, html, sections }
  }
  return result
}
