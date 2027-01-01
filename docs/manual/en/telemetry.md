# Configure telemetry on another device

Keep Velune running on the target with remote control enabled and the connection active. If the version is incompatible, update the target first.

1. [Pair only devices you trust](mobile.md). Paired devices can manage each other’s telemetry settings, including authentication data.
2. In telemetry settings, choose the target and read its configuration. Edit it directly or push your saved local configuration. A push includes authentication values. Verify the export switch and destination. A loopback address refers to the target device itself.
3. Save and check the effective status on the target. Send a test event from that device and confirm that the receiver gets it.

After a disconnect, read the target again. Compare saved and effective states before retrying. If settings took effect but events never arrive, check the receiver and [diagnostic settings](../../deployment/diagnostics.md).
