# Install Velune and run your first session

Start with one coding agent that works on your computer. Velune manages sessions and devices. You bring your own agent and model account.

## Choose a build

Read the installation notes for your build on [GitHub Releases](https://github.com/xiaoland/velune/releases). Check About Velune before following a menu path. Main can contain changes that have yet to ship in the preview.

| Device | Public preview |
| --- | --- |
| Mac | macOS 15 or later. In About This Mac, choose arm64 for Apple silicon or x86_64 for Intel. Builds use ad hoc signing and have no Apple notarization. |
| Windows | Hosts agents. [Build from source](../../deployment/development.md). |
| Android | Use the arm64 APK on Android 9 or later to control a desktop. |
| iPad and iPhone | Use your own Apple signing team. See [installation and pairing](mobile.md). |

## Check the agent first

1. Install Codex, Claude Code, Pi or an Agent Client Protocol (ACP) agent on your computer. Sign in following its instructions.
2. Open a terminal in a familiar project. On Mac, try `command -v codex` to find the Codex executable, then launch `codex`. Check that the agent can reply on its own.
3. In Alpha 3, open **Settings → Agent Runtimes**. Choose **Quick Import** or enter the executable path. In a current Mac source build, open **Settings → Agents** and check the [environment and access path](environments.md). Keep the agent’s own model connection for now.

## Ask a question you can verify

Create a session, select the agent you added and choose that same project. Try this prompt.

> Read the project without changing anything. Where is the test command defined? Link the file and quote the command. Don’t run it yet.

Check the linked file against the project. Return to the session list, reopen the conversation and ask “Which command runs just one test?” Once you see both messages, try [queuing a follow-up](conversations.md) or [continuing on your phone](mobile.md).

## If the first reply never arrives

- **Executable missing?** Check the path under the account that runs the agent. For remote execution, check on the remote host.
- **Model unavailable?** Check sign-in and usage in the same environment. For a custom provider, verify the model ID and [route order](model-routing.md).
- **Waiting for input?** Open the conversation and look for a question or a permission request. Approve only actions you understand.
