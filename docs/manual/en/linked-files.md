# Open a file from a remote session

On Mac, iPhone, iPad or Android, follow a file link in an agent reply or tool output. The preview fetches the file as it exists when you tap. It travels over the session connection without [port forwarding](port-forwarding.md).

## Go to a specific line

Ask the agent to link `src/main.rs#L42`. A range like `#L12-L18` highlights several lines. Positions such as `:42` and `:42:5` mark the whole line. If the line disappeared, the preview starts at the top.

Relative paths use the working directory at message time. Encode spaces as `%20` and a literal hash as `%23`. For another path, ask the agent for a full Markdown file link. Typing a path into your own message grants no file access.

## Keep a copy

UTF-8 text and source support selection and paging after download. Open other formats in a system app.

| Device | Save the file |
| --- | --- |
| Mac | Reveal the copy in Finder and copy it outside the cache. |
| iPhone or iPad | Save via Share. |
| Android | Share or save from the top-right menu. |

Local edits stay local. If loading fails, confirm the host is online, check that the source supports file access and verify the file still exists and fits the transfer limit. Retry from the original message.
