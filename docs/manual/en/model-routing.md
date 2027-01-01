# Route requests across models

A route groups provider models under one name. Use one to keep a fallback available or spread work across accounts. To start with a single agent’s native connection, follow [first session setup](get-started.md).

## Prepare two models

On Mac, open **Settings → AI Providers**. Select a subscription, add models from its catalog and search by name or ID. With [Devin](devin-provider.md) and Antigravity you can read the execution environment’s catalog during setup. For ChatGPT (Codex), Claude Code, Kimi Coding and Volcengine Ark Coding Plan, save the provider and complete sign-in or key setup first. Enter an ID manually if listing is unavailable.

## Create a primary and a fallback

1. Open **Settings → Model Routes** and choose **+**. Expand a model ID and select the provider. Select another model and continue. Selection order carries over. Use the arrow keys to expand entries and Space to select.
2. Name the route. Put the main model first. Its context window and reasoning effort options apply to the route. Drag the handle or use Option + Up or Down in the list. Weights move with the models.
3. Choose an allocation strategy. Use ordered selection for a fixed preference, round robin for rotation or weights for different shares. Enable session affinity to favor the current model. Mark the spare model as fallback only to reserve it until normal members are unavailable.
4. Run a trial in the editor. Inspect candidate order and skip reasons. The trial uses your draft and sends no request to a model. Save the route and check its trial again from the details view.

## Manage accounts and limits

Compare provider names below identical model IDs. Expand accounts and usage to inspect limits and reset times. Check the route’s own limit settings before changing an account used in multiple places.

- A daily cap is measured in percentage points. For example, if weekly usage starts at 38% and you want to stop at 52%, enter 14%.
- Use even pacing to distribute quota across the period. Leave it off for a simple daily limit.
- Balance protection reserves a dollar amount. If balance data is missing, verify the balance manually and supply input and output prices per million tokens for each paid model. Set an expiry if needed. Reconcile after external spending, top-ups or missing usage.

## Check an unexpected selection

For an automatic route with a free preference, run a trial to check that the intended free member comes first. Inspect skip reasons, daily caps and fallback flags. Availability can change before a real request. Check that the selected member supports any tools the task needs, including web search.
