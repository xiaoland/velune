# Work with multiple conversations

Use tabs to switch context or split a Mac workspace to compare replies. Check the active conversation before sending.

## Choose defaults for new sessions

Open **Settings → Agents** and check the environment and access path. Under New Session choose model, effort and permissions independently. Options depend on the agent. Permissions initially reuse your previous selection. Choose the agent default to defer to the agent each time or pick a fixed mode.

In an existing session, open the execution controls below the composer. Keep the current selection to retain the session’s model. If the list stays empty after Velune reloads the catalog, refresh it. Refreshing sends no message.

## Queue a follow-up or steer the current turn

While a task runs, queue “Report any tests you skipped” to send it after the current turn. Edit, reorder or withdraw pending messages from the queue. A queued message carries the settings you chose for it.

To correct an assumption now, request insertion into the active turn if the agent supports it. On Android and iPad, press and hold the queue button when both options are available. Insertion uses the running configuration. The agent may finish its current answer before acting on the correction. Check message order before resending.

## Ask a side question

Type `/` at the start of the composer or after a space. Filter the actions and **select** a suggestion. Sending directly passes the literal text to the agent.

1. Start a draft with `/side` or `/btw` and choose the suggestion. Ask a short question such as “What does that flag mean?” Use `/new` where available for a separate session that leaves the draft intact.
2. On Mac, expand the parent conversation and select the first child with a dashed bubble to return. Close the overlay or pane to return to the parent.
3. Copy anything you need to keep. Side conversations are temporary. To end one across devices, open its context menu and confirm deletion.

## Sync DeepSeek pins

Local pins work without additional setup. To write back to DeepSeek Harness, run `dsh --profile web` as the same user. Save the full loopback URL in `velune-web-url` inside that agent’s `DSH_HOME`. Give the agent user ownership and mode `600` before writing. The URL grants workspace access. Keep it out of chats, logs and Git. Update it after restart or remove the file to disable write-back.
