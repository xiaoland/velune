import { test, expect } from '@playwright/test'

async function capture(page, info, name) {
  await page.evaluate(() => document.fonts.ready)
  await expect(page.locator('h1')).toBeVisible()
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true)
  await page.screenshot({ path: info.outputPath(name + '.png'), fullPage: true })
}

for (const [root, other] of [['/', '/zh/'], ['/zh/', '/']]) {
  test(root + ' open a session, pair and inspect a file', async ({ page }, info) => {
    const problems = []
    page.on('pageerror', err => problems.push(err.message))
    page.on('response', response => { if (response.status() >= 400) problems.push(response.url()) })
    await page.goto(root)
    const animated = info.project.name === 'desktop'
    const frame = page.locator('figure img')
    const button = page.locator('figure button')
    await expect(button).toBeVisible()
    await expect(frame).toHaveAttribute('src', animated ? /workspace\.apng$/ : /workspace\.png$/)
    await frame.evaluate(img => img.decode())
    await capture(page, info, 'home')
    await button.click()
    await expect(frame).toHaveAttribute('src', animated ? /workspace\.png$/ : /workspace\.apng$/)
    await frame.evaluate(img => img.decode())
    await expect(page.locator('.button')).toHaveAttribute('href', 'https://github.com/xiaoland/velune/releases')
    for (const action of await page.locator('.actions a').all()) {
      expect(await action.evaluate(el => el.getClientRects().length)).toBe(1)
    }
    async function follow(scope, to) {
      await page.locator(scope + ' a[href="' + to + '"]').first().click()
      await expect.poll(() => new URL(page.url()).pathname).toBe(to)
    }
    await follow('.actions', root + 'get-started/')
    await capture(page, info, 'setup')
    await follow('article', root + 'mobile/')
    await capture(page, info, 'pair')
    await follow('nav', other + 'mobile/')
    await follow('article', other + 'guides/linked-files/')
    await follow('article', other + 'guides/port-forwarding/')
    await follow('nav', other + 'guides/')
    await expect(page.locator('.index li a')).toHaveCount(12)
    await capture(page, info, 'guides')
    await follow('.index', other + 'guides/local-mcp/')
    await capture(page, info, 'mcp')
    expect(problems).toEqual([])
  })
}

test('guides work without scripts and missing pages return 404', async ({ browser, baseURL }, info) => {
  const page = await browser.newPage({ baseURL, javaScriptEnabled: false, viewport: info.project.use.viewport })
  await page.goto('/zh/')
  await expect(page.locator('figure button')).toBeHidden()
  await expect(page.locator('figure img')).toHaveAttribute('src', '/macos-workspace.png')
  await page.locator('nav a[href="/zh/guides/"]').click()
  await page.locator('article a[href="/zh/guides/resource-library/"]').click()
  await expect(page.locator('h1')).toContainText('资源库')
  expect((await page.goto('/not-a-velune-page/')).status()).toBe(404)
  await page.close()
})
