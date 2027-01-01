# Use Velune MCP from an editor or terminal

Sessions launched by Velune connect automatically. Enable Velune MCP for an external client to discover agents, submit work and follow a turn without leaving your editor. Closing that client leaves submitted work running.

## Connect an external agent

1. On Mac, open **Settings → Agents**. Check the device, environment and access path. Under Resources, enable **Velune MCP**. You can also select the built-in server in the resource library and enable the agent there.
2. Wait for sync and keep the managing Velune instance running. Start a fresh session with the same native configuration. For Codex, check `CODEX_HOME`. Other clients sharing that configuration can read the `velune_local` entry too.
3. A local client launches `velune mcp` over stdio as the same OS user. An isolated environment needs a return path to the execution device. After a host restart, let the idle agent sync its new connection details. Resolve any native configuration changes in the library.

## Submit one task

Call `velune_find({"kind":"runtimes"})`. Select an enabled target and copy its `ref`. Confirm the execution environment. Set `target.cwd` to the absolute path on that machine. Mentioning a worktree in prose does not change the launch directory.

Pass an object like this to `velune_submit`. Replace the reference and path, and generate a fresh idempotency key for each new submission.

```json
{
  "target": {"runtime_ref": "RUNTIME_REF", "cwd": "/path/to/project"},
  "input": {"text": "Locate the failing test and explain how to reproduce it."},
  "idempotency_key": "NEW_UUID"
}
```

## Follow the receipt

Save `conversation_ref` and `turn_ref`. Call `velune_track({"turn_refs":["TURN_REF"],"max_wait_secs":30})` and inspect `ready` and `turns`. Track up to 32 distinct turns. A timeout ends the wait, so track again to resume.

Answer business questions addressed to the initiator with `velune_answer`. Leave approvals, sign-in and secret entry to the user. Read the latest reply from `latest_assistant_message` or page through history with `velune_read({"ref":"CONVERSATION_REF","view":"messages"})`.

If the connection drops before the receipt arrives, look up the original key with `velune_track({"idempotency_key":"ORIGINAL_KEY","max_wait_secs":0})`. Include the device for remote work. Check delivery before submitting again.

## Continue or stop

| Goal | Target |
| --- | --- |
| Find an active submission | Call `velune_find` with kind `turns`. Include `filters.history` for finished turns. |
| Resume an idle session | Submit with `target.conversation_ref` and a new key. |
| Steer the current turn | Use `target.turn_ref` with policy `steer` where supported. Track the original turn. |
| Queue work | Use policy `queued` and track the new turn reference. Resolve a paused queue in Velune. |
| Stop or withdraw | Call `velune_stop` with the exact turn reference in `ref` and check the final state. |

To target Devin, choose its enabled runtime. Keep `options.model` as listed and set `options.effort` independently. To use its subscription from a different agent, [add a provider](devin-provider.md).
