# Preview a local site on your phone

Forward a development server’s port to view the site on a [paired phone](mobile.md). For source or logs, use a [file link](linked-files.md) instead.

## Open a link from a session

1. Under Devices on the Mac, enable remote control. In Port Forwarding, allow trusted devices to start forwarding. This permission applies to the trusted group. Enable the Mac on your phone.
2. Tap the local web link returned by the Mac in the conversation. Open only trusted links, especially for admin pages without sign-in.
3. Return to the session after checking the page. Keep Velune in the foreground on iOS and iPadOS. On Android, the foreground service notification can reopen management or stop all forwarding.
4. Under **Devices → Port Forwarding**, reopen the site, copy its address or stop the rule. You can stop it on the Mac too.

**Stop forwarding when finished.** Other local programs on the listening device can connect. Keep authentication on the service and keep addresses with embedded credentials private.

## Create a rule manually

Open Port Forwarding on the device initiating the rule. The receiving side must allow control and forwarding. Arrows point from the listening port to the service.

| Start on | Direction | Example |
| --- | --- | --- |
| Phone, selecting Mac | Forward | Paste `http://localhost:3000/html/demo?view=1#panel` and choose forward and open. |
| Mac, selecting phone | Reverse | Enter service port `3000` and open the rule on the phone. Append the path to the actual listening address. |

Leave the listening port blank to reuse an existing web forward or choose an available port. Clear a busy explicit port and try again. For other TCP services enter a port number and use the appropriate client.

## Diagnose a failed preview

If creation fails, check pairing, switches, permissions and connectivity. Forwarding cannot traverse a third trusted device as an intermediary. Retrying from a failed link keeps the host and address.

If the rule exists, first open the site on the host. Check origin restrictions, host names, absolute links and TLS certificates if only the forwarded site fails. Velune passes TCP traffic through. If new connections stall, close unused tabs, clients or rules.
