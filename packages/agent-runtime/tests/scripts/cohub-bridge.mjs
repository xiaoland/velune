import { LiveBridge } from "../../resources/cohub_rpc.mjs";

export function bridgeFor(session, options = {}) {
  const bridge = new LiveBridge({ runtimeId: "test-runtime" });
  bridge.spaceId = "space";
  bridge.sessionId = "session";
  bridge.client = {
    space: () => ({ session: () => session, prompt: options.prompt, files: options.files, getRuntime: options.getRuntime }),
    onConnection: options.onConnection ?? (() => () => {}),
    publicAssets: options.publicAssets,
  };
  bridge.emitSnapshot = () => {};
  return bridge;
}
