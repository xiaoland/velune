# Choose where an agent runs

One Linux account can be reachable through a Velune node and through SSH from a second computer. Check the path before adding an agent or running a command.

## Check the target

1. Open **Settings → Runtime Environments**. Select the target and inspect its linked agents. Follow an agent to its settings and use the environment link under Run to return. Filtering leaves bindings alone.
2. Select the current path. New commands and newly added agents use this path. Expand the paths to see configuration, diagnostics and the environment ID.
3. If identification fails, reconnect and retry identification. Velune groups paths by a shared ID. Names and SSH aliases can differ.

## Correct a cloned environment

Velune reads or creates `~/.velune/environment-id` in the target login user’s home before applying the agent’s HOME override. A directly running development instance or custom data directory keeps the ID in its data directory.

Switch to the affected path and open the correction action under access paths. Give a clone a fresh ID or associate it with an existing environment. This rewrites the ID file. Check for a shared home first because all readers of that file see the change. If another node changed it in the meantime, identify again before confirming.
