"""Swift notices included by both device packaging and the Xcode native phase."""
import sys
from pathlib import Path


def swift_licenses(repo):
    paths = [
        repo / 'app/ios/Licenses/MarkdownUI-LICENSE.txt',
        repo / 'app/ios/Licenses/NetworkImage-LICENSE.txt',
        repo / 'app/mac/Licenses/swift-cmark-COPYING.txt',
        *sorted((repo / 'app/mac/Licenses/SwiftPackages').glob('*.txt')),
    ]
    return b''.join(path.read_bytes() for path in paths)


if __name__ == '__main__':
    sys.stdout.buffer.write(swift_licenses(Path.cwd()))
