import { formatCodeExcerpt } from "../src/lib/codeExcerpt.js";

const text = 'const example = "```";';
const excerpt = formatCodeExcerpt({
  path: "src/help.ts", line: 17, text, symbol: "example", kind: "Symbol", via: null,
});
if (excerpt !== `Project reference from src/help.ts:17\n\`\`\`\`\n${text}\n\`\`\`\``) {
  throw new Error(`Expected a fenced excerpt with a relative line reference, received ${excerpt}`);
}
