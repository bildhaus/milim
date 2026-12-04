import { deepEqual, equal } from "node:assert/strict";
import {
  approveRemoteContent,
  classifyMarkdownImageSource,
  isRemoteContentApproved,
  markdownLinkTarget,
  mermaidSourceReferencesExternal,
} from "../src/lib/markdownUrls.js";

// Remote images wait for a click; everything that cannot leave the device loads.
deepEqual(classifyMarkdownImageSource("https://attacker.example/p.png?d=ctx"), { kind: "remote", host: "attacker.example" });
deepEqual(classifyMarkdownImageSource("http://attacker.example:8080/p.png"), { kind: "remote", host: "attacker.example:8080" });
deepEqual(classifyMarkdownImageSource("HTTPS://Attacker.Example/p.png"), { kind: "remote", host: "attacker.example" });
deepEqual(classifyMarkdownImageSource("  https://attacker.example/p.png  "), { kind: "remote", host: "attacker.example" });
for (const sneaky of [
  "//attacker.example/p.png",
  "/\\attacker.example/p.png",
  "\\\\attacker.example/p.png",
  "https:attacker.example/p.png",
  "https:/attacker.example/p.png",
  "ht\ttps://attacker.example/p.png",
]) {
  deepEqual(classifyMarkdownImageSource(sneaky), { kind: "remote", host: "attacker.example" }, `${JSON.stringify(sneaky)} is remote`);
}
for (const lookalike of [
  "https://localhost.attacker.example/p.png",
  "http://127.0.0.1.attacker.example/p.png",
  "https://127.0.0.1@attacker.example/p.png",
  "https://attacker.example/127.0.0.1/p.png",
]) {
  equal(classifyMarkdownImageSource(lookalike).kind, "remote", `${lookalike} only looks local`);
}
for (const local of [
  "http://127.0.0.1:4173/shot.png",
  "http://localhost:5173/a.png",
  "https://localhost/a.png",
  "http://[::1]:8080/a.png",
  "http://asset.localhost/media/a.png",
  "asset://localhost/media/a.png",
  "data:image/png;base64,AAAA",
  "blob:http://localhost:5180/0b1c",
  "docs/diagram.png",
  "/assets/logo.svg",
  "./a.png?x=1",
]) {
  deepEqual(classifyMarkdownImageSource(local), { kind: "local" }, `${local} loads without asking`);
}
for (const blocked of ["", "   ", undefined, null, "javascript:alert(1)", "file:///etc/passwd", "ftp://example.com/a.png", "https://"]) {
  deepEqual(classifyMarkdownImageSource(blocked), { kind: "blocked" }, `${String(blocked)} is never requested`);
}

// Links route by scheme: HTTP(S) to the system browser, fragments in page, nothing else.
deepEqual(markdownLinkTarget("https://milim.ai/docs"), { kind: "external", url: "https://milim.ai/docs" });
deepEqual(markdownLinkTarget(" HTTP://localhost:5173/x "), { kind: "external", url: "HTTP://localhost:5173/x" });
deepEqual(markdownLinkTarget("#user-content-fn-1"), { kind: "fragment", id: "user-content-fn-1" });
deepEqual(markdownLinkTarget("#caf%C3%A9"), { kind: "fragment", id: "café" });
deepEqual(markdownLinkTarget("#%E0%A4%A"), { kind: "fragment", id: "%E0%A4%A" });
for (const ignored of [
  undefined,
  "",
  "#",
  "mailto:test@example.com",
  "file:///etc/passwd",
  "javascript:alert(1)",
  "tauri://localhost/index.html",
  "vscode://file/tmp/x",
  "docs/readme.md",
  "/settings",
  "//attacker.example/x",
  "https:attacker.example",
]) {
  deepEqual(markdownLinkTarget(ignored), { kind: "ignored" }, `${String(ignored)} must not navigate`);
}

// Mermaid renders on its own only when the source cannot fetch anything.
for (const plain of [
  "flowchart LR\n  A[Request] --> B{Cached?}\n  B -->|yes| C[Serve]",
  "sequenceDiagram\n  Alice->>Bob: line one\\nline two\n  Note over Alice,Bob: HTTP: 200 OK",
  "flowchart TD\n  A@{ shape: cyl, label: \"Store\" } --> B",
  "%%{init: {\"theme\": \"forest\"}}%%\nflowchart TD\n  A --> B",
  "---\ntitle: Release flow\n---\nflowchart TD\n  A --> B\n  click A \"javascript:alert(1)\"",
  "stateDiagram-v2\n  [*] --> Idle\n  Idle --> Running: start",
]) {
  equal(mermaidSourceReferencesExternal(plain), false, `plain diagram should render automatically:\n${plain}`);
}
for (const external of [
  'flowchart TD\n  A@{ img: "https://attacker.example/p.png?d=secret", label: "x" }',
  'flowchart TD\n  A@{ "img": "p.png" }',
  'flowchart TD\n  A@{ img: "//attacker.example/p.png" }',
  'flowchart TD\n  A@{ icon: "x", pos: "https:attacker.example/p.png" }',
  'flowchart TD\n  A@{ label: "ht\ttps:attacker.example/p.png" }',
  '%%{init: {"themeCSS": "svg { background-image: url(x.png) }"}}%%\nflowchart TD\n  A --> B',
  '%%{init: {"themeCSS": "svg { background-image: image-set(\'x.png\' 1x) }"}}%%\nflowchart TD\n  A --> B',
  '%%{init: {"themeCSS": "svg { background: \\75rl(x) }"}}%%\nflowchart TD\n  A --> B',
  '%%{init: {"fontFamily": "x} svg{background:u\\u0072l(https\\u003a\\u002f\\u002fattacker.example)} a{b:c"}}%%\nflowchart TD\n  A --> B',
  '---\nconfig:\n  themeCSS: "svg{background:url(https\\x3a\\x2f\\x2fattacker.example/p.png)}"\n---\nflowchart TD\n  A --> B',
  'flowchart TD\n  A@{ label: "h\\ttps:attacker.example" }',
  'flowchart LR\n  A --> B\n  click A "https://example.com/docs"',
]) {
  equal(mermaidSourceReferencesExternal(external), true, `diagram should wait for a request:\n${external}`);
}

// Approvals last for the session and stay bounded.
equal(isRemoteContentApproved("image:https://example.com/a.png"), false);
approveRemoteContent("image:https://example.com/a.png");
equal(isRemoteContentApproved("image:https://example.com/a.png"), true);
equal(isRemoteContentApproved("image:https://example.com/a.png?d=other"), false, "approval is for one exact URL");
for (let index = 0; index < 600; index += 1) approveRemoteContent(`image:https://example.com/${index}.png`);
equal(isRemoteContentApproved("image:https://example.com/a.png"), false, "the oldest approvals are evicted");
equal(isRemoteContentApproved("image:https://example.com/599.png"), true);
