# Velune 静态站

[读者和内容依据](PRODUCT.md) · [官网](https://velune.run/) · [中文官网](https://velune.run/zh/)

在本目录用 Node.js 24 生成 HTML。中文和英文共用页面结构，[正文](content.mjs)按主题成对维护。调整支持范围时，核对[公开发行资产和安装说明](https://github.com/xiaoland/velune/releases)以及对应版本的手册，并同步两份根 README。不要将只在开发分支可用的功能写成公开版承诺。

## 本地检查

```sh
node build.mjs
python3 -B check.py https://velune.run
python3 -m http.server --bind 127.0.0.1 --directory dist 8764
```

从首页打开安装和配对，分别切换语言。用窄屏和桌面检查标题、按钮对比度、截图原图和 GitHub 下载入口。检查脚本比对构建结果与目标域名，包括站点地图、语言版本、规范网址、分享和结构化数据。

## 发布到 Cloudflare Pages

项目使用 Direct Upload，生产分支为 `develop`。只发布生成的 `dist/`。生产构建默认使用 `https://velune.run`。更换主域名时，先在 Pages 绑定域名并核对 DNS 和证书，再设置 `SITE_ORIGIN` 重建并同步 GitHub Homepage 和双语 README。

```sh
export SITE_ORIGIN=https://velune.run
node build.mjs && python3 -B check.py "$SITE_ORIGIN" &&
  wrangler pages deploy dist --project-name velune-run --branch develop
```

发布后从线上读取 `/robots.txt` 和 `/sitemap.xml`，核对列出的每页返回 200、语言切换仍指向同一篇文章、不存在的路径返回 404。需要回退时在 Pages 中重新发布上一份通过检查的部署。

截图和标志取自仓库的 `assets/`。Manrope 拉丁可变字体取自 `@fontsource-variable/manrope@6.0.1`，随站点提供 [OFL](static/Manrope-OFL.txt)。
