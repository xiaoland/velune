import { lstatSync, rmSync } from "node:fs";
import { createServer } from "node:http";
import { pathToFileURL } from "node:url";
import { createHttpHandler } from "./http.mjs";
import { authorized } from "./protocol.mjs";
import { Sessions } from "./replay.mjs";
import { attachStreams } from "./stream.mjs";

const DAEMON_TOKEN_HEADER = "x-velune-daemon-token";

export function createDaemon({ token, journalRoot, childUser = {} }) {
  if (!token) throw new Error("A private daemon token is required");
  const secret = Buffer.from(token);
  const authenticated = (request) => authorized(secret, request.headers[DAEMON_TOKEN_HEADER]);
  const sessions = new Sessions(journalRoot);
  const options = { authenticated, sessions, childUser };
  const server = createServer(
    { requestTimeout: 30_000, headersTimeout: 10_000 },
    createHttpHandler(options),
  );
  const closeStreams = attachStreams(server, options);

  return {
    server,
    async close() {
      const closed = new Promise((resolve) => server.close(resolve));
      closeStreams();
      server.closeAllConnections();
      await sessions.stop();
      await closed;
    },
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const { VELUNE_DAEMON_TOKEN: token, VELUNE_RUN_AS_UID: uid, VELUNE_RUN_AS_GID: gid } = process.env;
  delete process.env.VELUNE_DAEMON_TOKEN;
  delete process.env.VELUNE_RUN_AS_UID;
  delete process.env.VELUNE_RUN_AS_GID;
  const childUser = uid === undefined ? {} : { uid: Number(uid), gid: Number(gid) };
  const journalRoot = "/tmp/velune-detached";
  const previous = lstatSync(journalRoot, { throwIfNoEntry: false });
  if (previous) {
    if (!previous.isDirectory() || previous.uid !== process.getuid() || (previous.mode & 0o077) !== 0) {
      throw new Error("Invalid daemon journal directory");
    }
    rmSync(journalRoot, { recursive: true, force: true });
  }
  const daemon = createDaemon({ token, childUser, journalRoot });
  daemon.server.listen(8080, "0.0.0.0");
  for (const signal of ["SIGTERM", "SIGINT"]) {
    process.once(signal, () => { void daemon.close(); });
  }
}
