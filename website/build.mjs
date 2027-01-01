import { cpSync, mkdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { layout } from './layout.mjs'
import { pages, repo, releases } from './content.mjs'

process.chdir(fileURLToPath(new URL('.', import.meta.url)))
const site = new URL(process.env.SITE_ORIGIN || 'https://velune.run').origin
const paths = []
rmSync('dist', { recursive: true, force: true })
cpSync('static', 'dist', { recursive: true })
cpSync('../assets/screenshots/workspace.apng', 'dist/workspace.apng')
cpSync('../assets/brand/velune-medium-graphite.svg', 'dist/velune.svg')
cpSync('../assets/brand/velune-small-theme.svg', 'dist/favicon.svg')
for (const view of ['macos-split-workspace', 'macos-workspace']) {
  cpSync('../assets/screenshots/' + view + '.png', 'dist/' + view + '.png')
}

write('fold.svg', readFileSync('dist/velune.svg', 'utf8')
  .replace('#232629', '#6471e2').replace('#737E89', '#333882'))
function write(path, body) {
  mkdirSync('dist/' + path.split('/').slice(0, -1).join('/'), { recursive: true })
  writeFileSync('dist/' + path, body.trim() + '\n')
}
for (const zh of [false, true]) {
  const t = (en, cn) => (zh ? cn : en)
  const lang = t('en', 'zh-Hans')
  const base = t('/', '/zh/')
  for (const [slug, p] of Object.entries(pages(zh))) {
    const url = site + base + slug
    paths.push(url)
    const alternate = t('/zh/', '/') + slug
    const graph = {
      '@context': 'https://schema.org',
      '@type': slug === 'guides/' ? 'CollectionPage' : slug ? 'TechArticle' : 'SoftwareApplication',
      name: slug ? p.heading : 'Velune',
      url,
      description: p.description.replaceAll('&amp;', '&'),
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
${layout(p, slug, base, alternate, t)}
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
