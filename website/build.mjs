import { cpSync, mkdirSync, rmSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { pages } from './content.mjs'

process.chdir(fileURLToPath(new URL('.', import.meta.url)))
const site = new URL(process.env.SITE_ORIGIN || 'https://velune.run').origin
const repo = 'https://github.com/xiaoland/velune'
const releases = repo + '/releases'
const paths = []
rmSync('dist', { recursive: true, force: true })
cpSync('static', 'dist', { recursive: true })
cpSync('../assets/brand/velune-medium-graphite.svg', 'dist/velune.svg')
cpSync('../assets/brand/velune-small-theme.svg', 'dist/favicon.svg')
for (const view of ['macos-split-workspace', 'macos-workspace']) {
  cpSync('../assets/screenshots/' + view + '.png', 'dist/' + view + '.png')
}

function write(path, body) {
  mkdirSync('dist/' + path.split('/').slice(0, -1).join('/'), { recursive: true })
  writeFileSync('dist/' + path, body.trim() + '\n')
}
function rows(items) {
  return (
    '<dl>' +
    items.map(([name, text]) => '<div><dt>' + name + '</dt><dd>' + text + '</dd></div>').join('\n') +
    '</dl>'
  )
}

for (const zh of [false, true]) {
  const t = (en, cn) => (zh ? cn : en)
  const lang = t('en', 'zh-Hans')
  const base = t('/', '/zh/')
  const start = t('Get started', '开始使用')
  const mobile = t('Mobile access', '移动端配对')
  const download = `<a class="button" href="${releases}">${t('Download preview', '下载预览版')}<svg aria-hidden="true" width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M12 3v12m-5-5 5 5 5-5M4 16v4h16v-4"/></svg></a>`
  function home(p) {
    return `<section class="hero">
      <h1>${p.heading}</h1><p>${p.intro}</p>
      <div class="actions">${download}<a href="${base}get-started/">${t('Setup guide', '安装指南')}</a></div>
      <figure>
        <a href="/macos-split-workspace.png"><img width="2800" height="1520" fetchpriority="high" src="/macos-split-workspace.png"
          alt="${t('Velune on macOS showing two sample conversations and a shared composer. View full size.', 'Velune 在 Mac 上并排显示两个示例会话和共享输入区，打开原图')}"></a>
        <figcaption>${t('Split view on macOS', 'Mac 上的分屏会话')}<a href="/macos-workspace.png">${t('View a single session', '查看单会话界面')}</a></figcaption>
      </figure>
    </section>
    <section class="features">${p.sections
      .map(
        ([name, text], i) => `
      <div><h2>${name}</h2><p>${text}</p>${i === 3 ? `<a href="${base}mobile/">${t('Pair a device', '配对移动设备')}</a>` : ''}</div>`,
      )
      .join('')}
    </section>
    <section class="reading"><h2>${t('Before you install', '安装前常见问题')}</h2>${rows(p.answers)}
      <a href="${base}get-started/">${t('Install Velune and connect an agent', '安装 Velune 并连接 Agent')}</a></section>`
  }

  function guide(p, isMobile) {
    return `<article class="reading">
      <h1>${p.heading}</h1><p class="lead">${p.intro}</p>
      <div class="actions">${download}<a href="${repo}">${t('Source code', '源代码')}</a></div>
      <h2>${p.platforms}</h2>${rows(p.builds)}
      <h2>${p.stepsTitle}</h2>
      <ol>${p.steps.map(([name, text]) => `<li><h3>${name}</h3><p>${text}</p></li>`).join('')}</ol>
      <a href="${base}${isMobile ? 'get-started/' : 'mobile/'}">${isMobile ? t('Set up your desktop', '设置桌面端') : t('Pair a phone or iPad', '配对手机或 iPad')}</a>
    </article>`
  }

  for (const [slug, p] of Object.entries(pages(t))) {
    const url = site + base + slug
    paths.push(url)
    const alternate = t('/zh/', '/') + slug
    const graph = {
      '@context': 'https://schema.org',
      '@type': slug ? 'TechArticle' : 'SoftwareApplication',
      name: slug ? p.heading : 'Velune',
      url,
      description: p.description,
      inLanguage: lang,
      image: site + '/macos-split-workspace.png',
      ...(slug
        ? { headline: p.heading, about: { '@type': 'SoftwareApplication', name: 'Velune', url: site + base } }
        : {
            applicationCategory: 'DeveloperApplication',
            operatingSystem: ['macOS', 'Windows', 'Android', 'iOS', 'iPadOS'],
            sameAs: repo,
            downloadUrl: releases,
            license: repo + '/blob/develop/LICENSE',
          }),
    }
    write(
      base.slice(1) + slug + 'index.html',
      `<!doctype html>
<html lang="${lang}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>${p.title}</title>
<meta name="description" content="${p.description}">
<link rel="canonical" href="${url}">
<link rel="alternate" hreflang="en" href="${site}/${slug}">
<link rel="alternate" hreflang="zh-Hans" href="${site}/zh/${slug}">
<link rel="alternate" hreflang="x-default" href="${site}/${slug}">
<link rel="icon" href="/favicon.svg">
<link rel="preload" as="font" type="font/woff2" href="/manrope.woff2" crossorigin>
<link rel="stylesheet" href="/style.css">
<meta property="og:site_name" content="Velune">
<meta property="og:type" content="${slug ? 'article' : 'website'}">
<meta property="og:locale" content="${t('en_US', 'zh_CN')}">
<meta property="og:title" content="${p.title}">
<meta property="og:description" content="${p.description}">
<meta property="og:url" content="${url}">
<meta property="og:image" content="${site}/macos-split-workspace.png">
<meta property="og:image:alt" content="${t('Velune split view on macOS', 'Velune 的 Mac 分屏工作区')}">
<meta name="twitter:card" content="summary_large_image">
<script type="application/ld+json">${JSON.stringify(graph)}</script>
</head>
<body>
<a class="skip" href="#main">${t('Skip to content', '跳到正文')}</a>
<nav><a class="brand" href="${base}"><img alt="" width="38" height="38" src="/velune.svg">Velune</a>
<a href="${base}get-started/">${start}</a><a class="mobile" href="${base}mobile/">${mobile}</a>
<a href="${repo}">GitHub</a><a href="${alternate}" lang="${t('zh-Hans', 'en')}">${t('中文', 'English')}</a></nav>
<main id="main">${slug ? guide(p, slug === 'mobile/') : home(p)}</main>
<footer><a href="${base}">Velune</a><a href="${base}get-started/">${start}</a><a href="${base}mobile/">${mobile}</a>
<a href="${repo}/issues">${t('Report an issue', '反馈问题')}</a><a href="${repo}/blob/develop/LICENSE">AGPL-3.0</a></footer>
</body></html>`,
    )
  }
}

write(
  '404.html',
  `<!doctype html><html lang="en"><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>Page not found | Velune</title><link rel="stylesheet" href="/style.css">
<main class="reading"><h1>Page not found</h1><p><a href="/">Velune home</a> / <a href="/zh/" lang="zh-Hans">返回中文首页</a></p></main></html>`,
)
write(
  'robots.txt',
  `User-agent: *
Allow: /
Sitemap: ${site}/sitemap.xml`,
)
write(
  'sitemap.xml',
  `<?xml version="1.0" encoding="UTF-8"?>
<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">
${paths.map((url) => '<url><loc>' + url + '</loc></url>').join('\n')}
</urlset>`,
)
const lines = Array.from(
  { length: 52 },
  (_, i) =>
    `<path d="M0 ${10 + i * 5} C550 ${-30 + 8 * i} 510 ${660 - i * 6} 880 390 S1260 ${i * 9} 1600 ${20 + i * 5}"/>`,
)
write(
  'lines.svg',
  `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1600 570" fill="none" stroke="#6783de" stroke-opacity=".58" stroke-width=".9">${lines.join('\n')}</svg>`,
)
