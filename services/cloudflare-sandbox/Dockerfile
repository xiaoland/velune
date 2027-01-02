FROM node:22-bookworm-slim

RUN apt-get update && apt-get install -y --no-install-recommends \
    bash ca-certificates curl git python3 ripgrep tini \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /opt/velune
COPY package.json package-lock.json ./
RUN npm ci --omit=dev --ignore-scripts && npm cache clean --force
ARG CLAUDE_CODE_VERSION=2.1.337
RUN if [ -n "$CLAUDE_CODE_VERSION" ]; then \
    npm install --global --no-audit --no-fund "@anthropic-ai/claude-code@$CLAUDE_CODE_VERSION" \
    && claude --version && npm cache clean --force; fi

COPY container/daemon.mjs container/http.mjs container/protocol.mjs \
     container/replay.mjs container/stream.mjs container/claude-wakeups.mjs ./container/
RUN install -d -o node -g node -m 0755 /workspace
ENV VELUNE_RUN_AS_UID=1000 VELUNE_RUN_AS_GID=1000 HOME=/home/node
WORKDIR /workspace
EXPOSE 8080
ENTRYPOINT ["tini", "--", "node", "/opt/velune/container/daemon.mjs"]
