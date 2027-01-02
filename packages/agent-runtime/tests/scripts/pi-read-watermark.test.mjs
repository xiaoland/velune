import assert from "node:assert/strict";
import {test} from "node:test";
import {piContentVersion} from "../../resources/pi_transcript.mjs";

test("Pi read watermark follows the displayed journal without timestamps", () => {
  const entries = [];
  const manager = {getEntries: () => entries, getSessionId: () => "fixture"};
  const history = {entries: []};
  function append(id, message) {
    const sourceEntry = {type: "message", id};
    entries.push(sourceEntry);
    history.entries.push({sourceEntry, messages: [message]});
  }
  append("input", {role: "user", content: "fixture"});
  append("answer", {role: "assistant", content: [{type: "text", text: "fixture"}]});
  const version = piContentVersion(manager, history);
  assert.deepEqual(version, {messageId: "pi:fixture:answer:0", sequence: 2, legacyUnixMs: null});
  append("tool", {role: "toolResult", content: [{type: "text", text: "fixture"}]});
  append("thinking", {role: "assistant", content: [{type: "thinking", thinking: "fixture"}]});
  assert.deepEqual(piContentVersion(manager, history), version);
  append("failure", {role: "assistant", content: [], stopReason: "error"});
  assert.deepEqual(piContentVersion(manager, history), {
    messageId: "pi:fixture:failure:0", sequence: 5, legacyUnixMs: null,
  });
});
