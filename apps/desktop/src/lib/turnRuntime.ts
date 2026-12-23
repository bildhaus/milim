import {
  accountRuntimeImage,
  OMITTED_IMAGE_NOTE,
  selectOutboundImageAttachments,
  type AccountRuntimeImage,
} from "./attachmentInput.js";
import type {
  AccountRuntimeMilimContext,
  AgentToolContext,
  ChatAttachment,
  ChatMessage,
  ToolApprovalMode,
} from "../api.js";
import { attachmentsToPromptContext, reviewCommentsToPromptContext } from "./attachmentWire.js";

export function utilityAccountRuntimeMilimContext({
  toolContext,
  toolApproval,
  planMode,
}: {
  toolContext: AgentToolContext;
  toolApproval: ToolApprovalMode;
  planMode: boolean;
}): AccountRuntimeMilimContext {
  return {
    tool_context: {
      ...toolContext,
      tool_approval_policy: toolApproval,
      tool_approval_grant: false,
      interactive_tool_approval: false,
      plan_mode: planMode,
    },
    memory_context: {},
    tool_mode: "none",
    enabled_tools: [],
    skill_mode: "none",
    enabled_skills: [],
  };
}

export function codexPromptFromMessages(messages: ChatMessage[]): string {
  return codexPromptWithSelectedImages(
    messages,
    selectOutboundImageAttachments(messages),
  );
}

function codexPromptWithSelectedImages(
  messages: ChatMessage[],
  selectedImages: Set<ChatAttachment>,
): string {
  return messages
    .map((message) => {
      const content = wireRuntimeMessageContent(message, selectedImages).trim();
      if (!content) return "";
      const role =
        message.role === "system"
          ? "System"
          : message.role === "assistant"
            ? "Assistant"
            : "User";
      return `${role}:\n${content}`;
    })
    .filter(Boolean)
    .join("\n\n");
}

export function accountRuntimeInputFromMessages(messages: ChatMessage[]): {
  prompt: string;
  images: AccountRuntimeImage[];
} {
  const selectedImages = selectOutboundImageAttachments(messages);
  return {
    prompt: codexPromptWithSelectedImages(messages, selectedImages),
    images: messages.flatMap((message) =>
      message.role === "user"
        ? (message.attachments ?? [])
            .filter((attachment) => selectedImages.has(attachment))
            .map(accountRuntimeImage)
            .filter((image): image is AccountRuntimeImage => image !== null)
        : [],
    ),
  };
}

function wireRuntimeMessageContent(
  message: ChatMessage,
  selectedImages: Set<ChatAttachment>,
): string {
  if (message.approval) return "";
  const attachmentContext = attachmentsToPromptContext(
    message.attachments,
    (attachment) =>
      selectedImages.has(attachment)
        ? "[Image attached as multimodal input.]"
        : OMITTED_IMAGE_NOTE,
  );
  return [
    message.content,
    attachmentContext,
    reviewCommentsToPromptContext(message.reviewComments),
  ].filter(Boolean).join("\n\n");
}
