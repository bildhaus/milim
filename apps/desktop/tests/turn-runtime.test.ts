import { strict as assert } from "node:assert";
import type { AgentToolContext } from "../src/api.js";
import {
  accountRuntimeInputFromMessages,
  codexPromptFromMessages,
  utilityAccountRuntimeMilimContext,
} from "../src/lib/turnRuntime.js";

const codexAttachmentPrompt = codexPromptFromMessages([
  {
    role: "user",
    content: "Use this context.",
    attachments: [
      {
        id: "att-1",
        name: "notes.md",
        mime: "text/markdown",
        size: 7,
        content: "# Notes",
      },
    ],
  },
]);
assert.match(codexAttachmentPrompt, /Use this context\./);
assert.match(
  codexAttachmentPrompt,
  /--- attachment name=notes\.md mime=text\/markdown size=7 ---/,
);
assert.match(codexAttachmentPrompt, /# Notes/);

const codexImageAttachmentPrompt = codexPromptFromMessages([
  {
    role: "user",
    content: "Look at this.",
    attachments: [
      {
        id: "att-image",
        name: "screen.png",
        mime: "image/png",
        size: 4,
        dataUrl: "data:image/png;base64,AAAA",
      },
    ],
  },
]);
assert.match(codexImageAttachmentPrompt, /Look at this\./);
assert.match(
  codexImageAttachmentPrompt,
  /Image attached as multimodal input/,
);
assert.doesNotMatch(codexImageAttachmentPrompt, /OCR/);
assert.deepEqual(
  accountRuntimeInputFromMessages([
    {
      role: "user",
      content: "Look at this.",
      attachments: [
        {
          id: "att-image",
          name: "screen.png",
          mime: "image/png",
          size: 4,
          dataUrl: "data:image/png;base64,AAAA",
        },
      ],
    },
  ]).images,
  [{ media_type: "image/png", data: "AAAA" }],
);

const compactionToolContext: AgentToolContext = {
  workspace: "C:\\work",
  privacy_mode: "block",
};
assert.deepEqual(
  utilityAccountRuntimeMilimContext({
    toolContext: compactionToolContext,
    toolApproval: "review",
    planMode: false,
  }).tool_context,
  {
    ...compactionToolContext,
    tool_approval_policy: "review",
    tool_approval_grant: false,
    interactive_tool_approval: false,
    plan_mode: false,
  },
);
