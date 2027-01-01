# Velune 静态站

[读者和内容依据](PRODUCT.md) · [官网](https://velune.run/) · [中文官网](https://velune.run/zh/)

正文用 Markdown 维护。网站与 GitHub 手册共用以下文件，修改后只需重新构建静态站。

| 内容 | English | 简体中文 |
| --- | --- | --- |
| 首页 | [en.md](../docs/site/en.md) | [zh.md](../docs/site/zh.md) |
| 目录与各主题 | [manual/en](../docs/manual/en/index.md) | [manual](../docs/manual/index.md) |
| 安装与配对 | [安装](../docs/manual/en/get-started.md) · [配对](../docs/manual/en/mobile.md) | [安装](../docs/manual/get-started.md) · [配对](../docs/manual/mobile.md) |

新增主题时，在两种语言的手册目录放置同名 Markdown，并在两份目录中加入入口。一级标题作为页面标题，第一段作为搜索摘要。站内链接使用相对 Markdown 路径。长文可以用二级标题导航。首页第一段之后依次为使用场景与常见问题两个二级标题，各条目用三级标题。安装包能力以对应的 [Release](https://github.com/xiaoland/velune/releases) 为准，源码独有的功能写在进阶指南。调整平台和版本时同步核对两份 README。

[Markdown 渲染](content.mjs)处理链接和标题。[页面结构](layout.mjs)与[样式](static/style.css)控制视觉和导航。[构建脚本](build.mjs)生成语言链接、结构化数据、站点地图和 robots.txt。没有运行时服务。正文和语言切换不依赖 JavaScript。

## 本地检查

在本目录使用 Node.js 24 和 Python 3。测试使用隔离的无头浏览器。

```sh
npm ci --ignore-scripts
npm run build
npx playwright install chromium
npm test
```

[网站 CI](../.github/workflows/website.yml)检查 1440、390、320 像素的页面和两种语言。从 Actions 的 website-journeys 产物查看截图和失败跟踪。在发布后设置 `WEBSITE_URL=https://velune.run npm test` 可重跑线上流程。

## 更新演示素材

[原生 CI](../.github/workflows/pr-native-consumers.yml)在涉及 Mac 的 PR 上运行隔离会话、重启恢复和侧栏行程，把浅色、深色 PNG 和 APNG 放在 mac-native-acceptance 产物的 workspace-screenshots 下。只选用已核对内容、尺寸和脱敏情况的示例窗口。CI 不会自动对外发布图片。

首页和 README 共用 [workspace.apng](../assets/screenshots/workspace.apng)。用 Pillow 12.3.0 从仓库根目录运行以下命令。保留单会话和分屏的静态图，检查第一帧以及减少动态效果下的显示。

```sh
python3 scripts/workspace-apng.py assets/screenshots/workspace.apng assets/screenshots/macos-workspace.png assets/screenshots/macos-split-workspace.png
```

## 发布到 Cloudflare Pages

项目使用 Direct Upload，生产分支为 `develop`。只发布生成的 `dist/`。生产构建默认使用 `https://velune.run`。更换主域名时，先在 Pages 绑定域名并核对 DNS 和证书，再设置 `SITE_ORIGIN` 重建并同步 GitHub Homepage 和双语 README。

```sh
export SITE_ORIGIN=https://velune.run
npm run build && npm test &&
  wrangler pages deploy dist --project-name velune-run --branch develop
```

发布后从线上读取 `/robots.txt` 和 `/sitemap.xml`，核对列出的每页返回 200、语言切换仍指向同一篇文章、不存在的路径返回 404。需要回退时在 Pages 中重新发布上一份通过检查的部署。

截图和标志取自仓库的 `assets/`。Manrope 拉丁可变字体取自 `@fontsource-variable/manrope@6.0.1`，随站点提供 [OFL](static/Manrope-OFL.txt)。
