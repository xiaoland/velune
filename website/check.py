"""Check the public URLs emitted by build.mjs before deploying to Pages."""

import json
import sys
from html.parser import HTMLParser
from pathlib import Path
from xml.etree import ElementTree

ROOT = Path(__file__).parent / "dist"


class Page(HTMLParser):
    def __init__(self, file):
        super().__init__()
        self.tags = []
        self.schema = None
        self.feed(file.read_text(encoding="utf-8"))
        self.close()

    def handle_starttag(self, tag, attrs):
        self.tags.append((tag, dict(attrs)))

    def handle_data(self, data):
        if self.lasttag == "script" and data.strip():
            self.schema = json.loads(data)

    def select(self, tag, **attrs):
        return [a for name, a in self.tags if name == tag and attrs.items() <= a.items()]


def check(origin):
    paths = {"/" + str(file.relative_to(ROOT))[: -len("index.html")] for file in ROOT.rglob("index.html")}
    urls = {node.text for node in ElementTree.parse(ROOT / "sitemap.xml").findall(".//{*}loc")}
    assert paths and urls == {origin + path for path in paths}, urls
    assert f"Sitemap: {origin}/sitemap.xml" in (ROOT / "robots.txt").read_text()
    for path in sorted(paths):
        page = Page(ROOT / path[1:] / "index.html")
        url = origin + path
        assert len(page.select("h1")) == 1, path
        assert page.select("link", rel="canonical")[0]["href"] == url, path
        assert page.select("meta", property="og:url")[0]["content"] == url, path
        assert page.schema["url"] == url, path
        assert page.schema["description"] == page.select("meta", name="description")[0]["content"], path
        slug = path.removeprefix("/zh/").lstrip("/")
        alternates = {a["hreflang"]: a["href"] for a in page.select("link", rel="alternate")}
        assert (
            alternates
            == {
                "en": origin + "/" + slug,
                "zh-Hans": origin + "/zh/" + slug,
                "x-default": origin + "/" + slug,
            }
            and set(alternates.values()) <= urls
        ), path
        for _, attrs in page.tags:
            for attr in ("href", "src"):
                link = attrs.get(attr, "")
                if link.startswith("/"):
                    assert link in paths or (ROOT / link[1:]).is_file(), (path, link)
        print(url)


if __name__ == "__main__":
    check(sys.argv[1].rstrip("/"))
