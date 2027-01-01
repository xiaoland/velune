import { releases, repo } from './content.mjs'

function screenshot(t) {
  return `<figure>
    <div class="stage"><a href="/workspace.apng">
      <img width="2000" height="1232" fetchpriority="high" src="/macos-workspace.png"
        alt="${t('Single session on macOS. Open the full-size animation.', 'Mac 单会话，打开完整动图')}">
    </a></div>
    <figcaption><span>${t('macOS · Sample sessions', 'macOS · 示例会话')}</span>
    <button type="button" hidden data-play="${t('Play demo', '播放演示')}" data-pause="${t('Stop demo', '停止演示')}"></button>
    <a href="/macos-split-workspace.png">${t('Split view', '分屏原图')} ↗</a></figcaption>
    <script defer src="/demo.js"></script>
  </figure>`
}

function home(p, base, t) {
  const [intro, journey, faq] = p.html.split('<h2 ')
  const [head, ...steps] = journey.split('<h3 ')
  return `<section class="hero wrap">
    <div><h1>${p.heading}</h1>${intro}
    <div class="actions"><a class="button" href="${releases}">${t('Download preview', '下载预览版')} ↓</a>
    <a href="${base}get-started/">${t('Setup guide', '安装指南')} →</a></div>
    <small>${t('macOS and Android · Open source', 'macOS 和 Android · 开源')}</small></div>
    ${screenshot(t)}
  </section>
  <section class="journey"><div class="wrap"><h2 ${head}
    <div class="steps">${steps.map(step => '<div><h3 ' + step + '</div>').join('')}</div>
  </div></section>
  <section class="faq wrap"><h2 ${faq}</section>`
}

export function layout(p, slug, base, alternate, t) {
  function link(dest, label, cls = '') {
    return dest === slug
      ? `<span aria-current="page" class="${cls}">${label}</span>`
      : `<a href="${base}${dest}" class="${cls}">${label}</a>`
  }
  const guides = link('guides/', t('Guides', '用户指南'))
  const nav = `<nav class="wrap">
    ${link('', '<img alt="" width="38" height="38" src="/velune.svg">Velune', 'brand')}
    ${guides}<a class="git" href="${repo}">GitHub ↗</a>
    <a hreflang="${t('zh-Hans', 'en')}" href="${alternate}" lang="${t('zh-Hans', 'en')}">${t('中文', 'English')}</a>
  </nav>`
  const index = slug === 'guides/'
  const toc = p.sections.length >= 5 ? `<aside><strong>${t('On this page', '本页目录')}</strong>
    ${p.sections.map(([id, label]) => `<a href="#${id}">${label}</a>`).join('')}</aside>` : ''
  const body = index ? p.html.replace(/<h2 (.*?)<\/ul>/gs, '<section><h2 $1</ul></section>') : p.html
  const article = `<div class="wrap guide${index ? ' index' : ''}">
    <header>${index ? '' : guides + ' / ' + (['get-started/', 'mobile/'].includes(slug)
      ? t('Public preview', '公开预览版') : t('Source build · Features may differ in the preview', '当前源码 · 预览版功能可能有差异'))}
      <h1>${p.heading}</h1></header>
    ${toc}
    <article>${body}
      <div class="end">${index ? link('get-started/', t('Get started →', '开始使用 →')) : guides}
        <a href="${repo}/blob/develop/${p.file}">${t('View Markdown', '查看原文')} ↗</a></div>
    </article>
  </div>`
  return `${nav}<main id="main">${slug ? article : home(p, base, t)}</main>
  <footer class="wrap">${link('', 'Velune')}${guides}
    <a href="${repo}">GitHub</a>
    <a href="${repo}/issues">${t('Report an issue', '反馈问题')}</a>
    <a href="${repo}/blob/develop/LICENSE">AGPL-3.0</a>
  </footer>`
}
