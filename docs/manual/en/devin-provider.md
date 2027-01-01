# Use a Devin subscription for models

Add a Devin subscription under **Settings → AI Providers** on Mac to let compatible agents use these models through Velune’s gateway. To send tasks to Devin itself, see [Velune MCP](local-mcp.md).

## Add a subscription

1. Run `devin auth login` under the executing account. Find its executable with `command -v devin`.
2. In AI Providers, select **+** and choose a Devin subscription. Leave SSH blank on the provider device. For another host use an SSH alias or `user@host` and its absolute executable path. That host also needs Python 3.
3. Continue and select the models you need from the target CLI’s catalog. Search by name or ID. Nothing is selected by default. Create the provider.

To extend it, open the subscription and add more models. Complete sign-in as the same execution user if prompted. Retry after a failed lookup without losing your selections. Choose reasoning effort separately even when an ID ends in `-medium`. For fallback models, [create a route](model-routing.md).

## Check usage

Select the subscription to refresh daily and weekly usage, check resets and inspect history. Edit its usage limits to set daily and weekly caps separately. When using Devin as the agent, check the account in the agent’s execution environment as well.
