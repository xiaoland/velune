# Share agent resources on Mac

Use the library to manage instructions, skills, MCP servers and subagent definitions. Pick a category and press Command + F to search. The plus button creates a resource. With the sidebar collapsed, open the upper-right menu for Git sources or agent configurations.

## Import one resource

Open the other items found in agents or choose agent configurations under Sources. Select the device and agent. Review unsupported fields and remove secrets before copying any configuration.

- **Copy only** leaves the original intact. Try this when testing a skill with a second agent.
- **Take over and sync** rewrites native configuration in the supported format. Resolve name conflicts individually. Saving later changes updates enabled agents. When stopping sync, choose whether to keep the file.

For MCP, paste a single server or wrap one server in `mcpServers`. Use `command` for a process or `url` for HTTP. Arguments, environment values and header values must be strings. To enable the built-in server see [Velune MCP](local-mcp.md).

## Limit a resource to one project

1. Open a saved resource and its scope panel. Verify the target agent’s device and environment. Choose setup or edit on that row.
2. Choose a condition and supply the actual project path, provider or model. Use IDs if the catalog is unavailable. A separate Git worktree may need its own path. Check the launch preview against the target directory.
3. Start a fresh session. Reattaching to a running process keeps its original configuration.

A rule for all projects can write to native configuration where supported, affecting terminal sessions too. Moving to conditional loading may require removing native configuration. Read the proposed changes before confirming. After reconnecting a device, check the library for sync conflicts.

## Review hooks and Git updates

Inspect the command, event, matcher and timeout before enabling a command hook. Review scripts in skills too. Before updating from Git, compare upstream changes and any local modifications. Check the effective scope and launch preview again after the update.

The [example tree](../../../examples/resource-library/velune/v1) shows the versioned layout. Under `velune/v1/` use `instructions/name.md`, `skills/name/SKILL.md`, `mcp/name.json` and `roles/name.json`. Keep relative paths and executable flags in skill folders. Roles require `description` and `instructions`. Path rules require `pattern` and `body`. A hook needs `event` and `command` and can include a matcher and a positive `timeoutSeconds`.
