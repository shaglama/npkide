import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { InvertedChatDock, type UiChatMessage } from "./InvertedChatDock.js";

function render(messages: readonly UiChatMessage[]) {
  return renderToStaticMarkup(
    <InvertedChatDock messages={messages} proposals={[]} ollamaModels={null} onSendMessage={() => true} />,
  );
}

const question: UiChatMessage = {
  seq: 1,
  msgId: "question",
  role: "auditor",
  agentBadge: "Question",
  markdown: "Continue?",
  quickChoices: ["Yes & go", "No"],
};

describe("Chat questions and streams", () => {
  it("offers quick replies for the latest unanswered question only", () => {
    const html = render([question]);
    expect(html).toContain('aria-label="Quick replies"');
    expect(html).toContain("Yes &amp; go</button>");
    const answer: UiChatMessage = {
      seq: 2, msgId: "answer", role: "user", agentBadge: "User", markdown: "Maybe",
    };
    expect(render([question, answer])).not.toContain("Quick replies");
    const nextQuestion = { ...question, seq: 3, msgId: "free", quickChoices: [] };
    expect(render([question, nextQuestion])).not.toContain("Quick replies");
  });

  it("marks a partial stream until its last chunk arrives", () => {
    const message: UiChatMessage = {
      seq: 1, msgId: "stream", role: "assistant", agentBadge: "Agent", markdown: "A",
    };
    expect(render([{ ...message, stream: { chunkIndex: 0, final: false } }])).toContain("Streaming");
    expect(render([{ ...message, stream: { chunkIndex: 1, final: true } }])).not.toContain("Streaming");
  });
});
