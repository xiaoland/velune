# Pair a phone or iPad

Your phone controls the original desktop session. [Send a message on the desktop](get-started.md) first. Keep the computer awake, online and running Velune.

## Install the mobile client

- **Android** users can get the arm64 APK from [Releases](https://github.com/xiaoland/velune/releases).
- **iPad** users need Xcode, Rust and the `aarch64-apple-ios` target on a Mac. Sign in to Xcode and download the Velune source matching the Mac app. Connect the iPad, trust the Mac and enable Developer Mode. On the Mac, choose **Settings → Devices → Install on iPad…** and select the source folder, signing team and device.
- **iPhone** users can [build from source](../../deployment/development.md) with their own signing team.

## Establish trust

1. In **Settings → Devices** on the computer, allow remote control and create a control device invitation. Keep the QR code and invitation private.
2. Add a device on mobile and scan the code or paste the invitation. Compare the verification codes on both screens. Approve on the desktop only if they match. Cancel unexpected requests and create a fresh invitation.
3. Enable the paired computer on mobile. Open a familiar session and send a short follow-up. Check that it appears in the original conversation on the computer. Closing the mobile app leaves the desktop task running.

## Paired but no sessions?

Check the selected computer and the switches on both devices. Resume any paused connection. Confirm the desktop app is running and can see the session. Check versions if either side reports incompatibility. Read the latest history before retrying a message to avoid duplicate work.

## Inspect the result

Ask for a [source file and line number](linked-files.md) or a link to the local development server. Web previews require a separate [port forwarding permission](port-forwarding.md). Pair only devices you trust. Current source builds also let paired devices [manage telemetry settings](telemetry.md).
