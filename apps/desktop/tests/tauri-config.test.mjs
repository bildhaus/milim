import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join } from "node:path";

const root = fileURLToPath(new URL("..", import.meta.url));
const packageJson = JSON.parse(
  readFileSync(join(root, "package.json"), "utf8"),
);
const config = JSON.parse(
  readFileSync(join(root, "src-tauri", "tauri.conf.json"), "utf8"),
);
const cargoToml = readFileSync(join(root, "src-tauri", "Cargo.toml"), "utf8");
const macosInfoPlist = readFileSync(
  join(root, "src-tauri", "Info.plist"),
  "utf8",
);
const tauriLib = readFileSync(join(root, "src-tauri", "src", "lib.rs"), "utf8");
const tauriBuildScript = readFileSync(join(root, "src-tauri", "build.rs"), "utf8");
const repoVersion = readFileSync(
  join(root, "..", "..", "VERSION"),
  "utf8",
).trim();
const capabilities = JSON.parse(
  readFileSync(join(root, "src-tauri", "capabilities", "default.json"), "utf8"),
);
const topBar = readFileSync(
  join(root, "src", "components", "TopBar.tsx"),
  "utf8",
);
const windowControls = readFileSync(
  join(root, "src", "components", "WindowControls.tsx"),
  "utf8",
);
const windowDrag = readFileSync(
  join(root, "src", "ui", "windowDrag.ts"),
  "utf8",
);
const resizeHandles = readFileSync(
  join(root, "src", "components", "ResizeHandles.tsx"),
  "utf8",
);
const previewPanel = readFileSync(
  join(root, "src", "components", "PreviewPanel.tsx"),
  "utf8",
);
const chatView = readFileSync(
  join(root, "src", "components", "ChatView.tsx"),
  "utf8",
);
const assistantMessage = readFileSync(
  join(root, "src", "components", "AssistantMessage.tsx"),
  "utf8",
);
const toolApprovalPrompt = readFileSync(
  join(root, "src", "components", "ToolApprovalPrompt.tsx"),
  "utf8",
);
const sidebar = readFileSync(
  join(root, "src", "components", "Sidebar.tsx"),
  "utf8",
);
const globalStyleFiles = [
  "foundation.css",
  "shell-overlays.css",
  "shell.css",
  "chat.css",
  "workspaces.css",
];
const styleFiles = [
  ...globalStyleFiles,
  "settings.css",
  "inspector.css",
  "media-manager.css",
  "pull-requests.css",
];
const styleEntry = readFileSync(join(root, "src", "styles.css"), "utf8");
const foundationStyles = readFileSync(
  join(root, "src", "foundation.css"),
  "utf8",
);
const settingsStyles = readFileSync(join(root, "src", "settings.css"), "utf8");
const expectedStyleEntry =
  globalStyleFiles.map((file) => `@import "./${file}";`).join("\n") + "\n";
if (styleEntry !== expectedStyleEntry) {
  throw new Error("styles.css must preserve the ordered desktop CSS imports");
}
for (const needle of [
  ".btn-ghost, .btn-accent, .btn-file",
  ".btn-accent:disabled",
  ".btn-accent:focus-visible",
  ".btn-ghost.running::before",
  "@keyframes spin",
]) {
  if (!foundationStyles.includes(needle)) {
    throw new Error(`Eager button primitives must include ${needle}`);
  }
}
if (settingsStyles.includes(".btn-ghost, .btn-accent, .btn-file")) {
  throw new Error("Shared button primitives must not depend on lazy settings CSS");
}
if (!toolApprovalPrompt.includes('<button className="approval-btn" type="button"')) {
  throw new Error("Tool approval links must use the Milim approval button style");
}
const styles = styleFiles
  .map((file) => readFileSync(join(root, "src", file), "utf8"))
  .join("\n");
if (assistantMessage.includes("STREAMING_MARKDOWN_CHAR_LIMIT")) {
  throw new Error(
    "Long live answers must keep the Markdown renderer instead of switching to preserved text",
  );
}
const nativePreviewBlockerFiles = [
  ["App.tsx", 2],
  [join("components", "SheetDialog.tsx"), 1],
  [join("components", "ContextMenu.tsx"), 1],
  [join("components", "chat", "RecentThreadSwitcherOverlay.tsx"), 1],
  [join("components", "ModelPicker.tsx"), 1],
  [join("components", "TopBar.tsx"), 1],
  [join("settings", "SettingsSurface.tsx"), 1],
];
const cargoVersion = cargoToml.match(/^version = "([^"]+)"$/m)?.[1];
const tauriFeatures =
  cargoToml.match(
    /^tauri = \{ version = "2", features = \[([^\]]*)\] \}$/m,
  )?.[1] ?? "";

if (config.productName !== "milim") {
  throw new Error(`Tauri productName must be milim, got ${config.productName}`);
}

if (!packageJson.scripts?.tauri?.includes("--env-file-if-exists=../../.env.local")) {
  throw new Error("Tauri commands must load the ignored repo-root .env.local when present");
}

if (!packageJson.scripts?.["tauri:dev"]?.includes("--additional-watch-folders ../../../crates")) {
  throw new Error("Tauri dev must rebuild when workspace Rust crates change");
}

if (config.identifier !== "com.omershatz.milim") {
  throw new Error(
    `Tauri bundle identifier must be com.omershatz.milim, got ${config.identifier}`,
  );
}

if (config.app?.windows?.[0]?.title !== "milim") {
  throw new Error(
    `Tauri main window title must be milim, got ${config.app?.windows?.[0]?.title}`,
  );
}

if (config.app?.windows?.[0]?.dragDropEnabled !== false) {
  throw new Error("Tauri native drag/drop must stay disabled so the Milim window receives HTML5 file drops");
}

if (String(config.identifier).endsWith(".app")) {
  throw new Error("Tauri bundle identifier must not end with .app");
}

if (config.version !== packageJson.version) {
  throw new Error(
    `Tauri version ${config.version} must match package.json ${packageJson.version}`,
  );
}

if (cargoVersion !== packageJson.version) {
  throw new Error(
    `Tauri Cargo version ${cargoVersion ?? "(missing)"} must match package.json ${packageJson.version}`,
  );
}

if (!tauriFeatures.includes('"unstable"')) {
  throw new Error(
    "Native artifact-panel URL webviews require Tauri's unstable Cargo feature",
  );
}

if (!tauriFeatures.includes('"tray-icon"')) {
  throw new Error(
    "Desktop background tray support requires Tauri's tray-icon Cargo feature",
  );
}

if (config.app?.macOSPrivateApi !== true) {
  throw new Error(
    "macOS transparent preview overlays require app.macOSPrivateApi",
  );
}

if (!tauriFeatures.includes('"macos-private-api"')) {
  throw new Error(
    "macOS transparent preview overlays require Tauri's macos-private-api Cargo feature",
  );
}

for (const key of ["NSLocalNetworkUsageDescription", "NSBonjourServices"]) {
  if (!macosInfoPlist.includes(`<key>${key}</key>`)) {
    throw new Error(`macOS Info.plist must declare ${key} for trusted-network discovery`);
  }
}

if (!macosInfoPlist.includes("<string>_milim._tcp.</string>")) {
  throw new Error("macOS Info.plist must declare the _milim._tcp. Bonjour service");
}

if (repoVersion !== packageJson.version) {
  throw new Error(
    `Root VERSION ${repoVersion} must match package.json ${packageJson.version}`,
  );
}

// The release contract (docs/wiki/release.md): every version surface below is
// identical to the root VERSION file. A stale one ships a build that reports
// the wrong version, or fails a release or store workflow after the tag
// exists. These checks only read; bump every surface together.
{
  const repoRoot = join(root, "..", "..");
  const readRepo = (...parts) => readFileSync(join(repoRoot, ...parts), "utf8");
  /** `[label, value]` for every place the version is written down. */
  const surfaces = [];
  const problems = [];

  const workspaceToml = readRepo("Cargo.toml");
  surfaces.push([
    "Cargo.toml [workspace.package] version",
    workspaceToml.match(/^\[workspace\.package\]\r?\n(?:(?!\[).*\r?\n)*?version = "([^"]+)"/m)?.[1],
  ]);
  surfaces.push(["apps/desktop/package.json version", packageJson.version]);
  surfaces.push(["apps/desktop/src-tauri/Cargo.toml version", cargoVersion]);
  surfaces.push(["apps/desktop/src-tauri/tauri.conf.json version", config.version]);
  surfaces.push([
    "apps/mobile/package.json version",
    JSON.parse(readRepo("apps", "mobile", "package.json")).version,
  ]);
  surfaces.push([
    "apps/mobile/android/app/build.gradle default version name",
    readRepo("apps", "mobile", "android", "app", "build.gradle").match(
      /^def milimVersionName = System\.getenv\("MILIM_MOBILE_VERSION"\) \?: "([^"]+)"/m,
    )?.[1],
  ]);

  const marketingVersions = [
    ...readRepo("apps", "mobile", "ios", "MilimMobile.xcodeproj", "project.pbxproj").matchAll(
      /MARKETING_VERSION = "?([^";]+)"?;/g,
    ),
  ].map((match) => match[1]);
  if (marketingVersions.length !== 2) {
    problems.push(
      `apps/mobile/ios/MilimMobile.xcodeproj/project.pbxproj must set MARKETING_VERSION exactly twice (found ${marketingVersions.length})`,
    );
  }
  marketingVersions.forEach((value, index) =>
    surfaces.push([`iOS project.pbxproj MARKETING_VERSION entry ${index + 1}`, value]),
  );

  // The workspace's own packages in a lockfile: named milim-*, with no
  // `source` (registry and git dependencies have one).
  const lockedMilimPackages = (lockfile) =>
    lockfile
      .split(/^\[\[package\]\]\r?$/m)
      .slice(1)
      .map((block) => ({
        name: block.match(/^name = "([^"]+)"/m)?.[1],
        version: block.match(/^version = "([^"]+)"/m)?.[1],
        local: !/^source = /m.test(block),
      }))
      .filter((entry) => entry.local && /^milim(-|$)/.test(entry.name ?? ""));
  for (const [label, parts, required] of [
    ["Cargo.lock", ["Cargo.lock"], "milim-server"],
    ["apps/desktop/src-tauri/Cargo.lock", ["apps", "desktop", "src-tauri", "Cargo.lock"], "milim-desktop"],
  ]) {
    const entries = lockedMilimPackages(readRepo(...parts));
    if (!entries.some((entry) => entry.name === required)) {
      problems.push(`${label} must have a ${required} package entry`);
    }
    for (const entry of entries) surfaces.push([`${label} package ${entry.name}`, entry.version]);
  }

  const releases = JSON.parse(readRepo("apps", "desktop", "src", "update", "releases.json"));
  const [latestRelease] = Object.keys(releases);
  surfaces.push(["apps/desktop/src/update/releases.json top entry", latestRelease]);
  surfaces.push([
    "apps/desktop/src/update/releases.json top entry's version field",
    releases[latestRelease]?.version,
  ]);

  for (const [label, value] of surfaces) {
    if (value !== repoVersion) {
      problems.push(`${label} is ${value ?? "(missing)"}, but VERSION is ${repoVersion}`);
    }
  }
  if (problems.length > 0) {
    throw new Error(`Version surfaces must all match the root VERSION file:\n  ${problems.join("\n  ")}`);
  }
}

const csp = config.app?.security?.csp ?? "";
if (!csp.includes("img-src 'self' asset: http://asset.localhost data: blob: https: http://127.0.0.1:* http://localhost:* http://[::1]:*")) {
  throw new Error("Tauri CSP must allow HTTPS and localhost images");
}

if (!csp.includes("media-src 'self' blob: data: https: http://127.0.0.1:* http://localhost:* http://[::1]:*")) {
  throw new Error("Tauri CSP must allow generated HTTPS, data, blob, and localhost media");
}

for (const directive of ["img-src", "media-src"]) {
  const sources = csp.split(";").find((value) => value.trim().startsWith(`${directive} `))?.trim().split(/\s+/) ?? [];
  if (sources.includes("http:")) throw new Error(`Tauri CSP must not allow arbitrary public HTTP ${directive === "img-src" ? "images" : "media"}`);
}

if (!csp.includes("frame-src blob: data:")) {
  throw new Error(
    "Tauri CSP must allow sandboxed blob/data artifact preview frames",
  );
}

if (
  !csp.includes(
    "frame-src blob: data: https: http://127.0.0.1:* http://localhost:* http://[::1]:*",
  )
) {
  throw new Error(
    "Tauri CSP must allow HTTPS and localhost artifact-panel URL previews",
  );
}

if (csp.includes("frame-src blob: data: http:")) {
  throw new Error("Tauri CSP must not allow arbitrary public HTTP frames");
}

if (!previewPanel.includes("srcDoc={previewDocument.source}")) {
  throw new Error("Artifact previews must render HTML through iframe srcDoc");
}

if (!previewPanel.includes('setPreviewDocument({ key: "", source: "" })')) {
  throw new Error("Artifact previews must clear stale HTML before rebuilding");
}

if (!previewPanel.includes('src="about:blank"')) {
  throw new Error("Artifact preview iframes must keep an inert src fallback");
}

if (previewPanel.includes("URL.createObjectURL(new Blob([previewDocument.source]")) {
  throw new Error(
    "Artifact previews must not use blob object URLs for iframe HTML",
  );
}

// GitPanel modals inherit the blocker marker from SheetDialog.
const gitPanelSheets =
  readFileSync(join(root, "src", "components", "GitPanel.tsx"), "utf8").match(/<SheetDialog\b/g)?.length ?? 0;
if (gitPanelSheets < 3) {
  throw new Error(`components/GitPanel.tsx must render its modals through SheetDialog, found ${gitPanelSheets}`);
}

for (const [file, expectedCount] of nativePreviewBlockerFiles) {
  const source = readFileSync(join(root, "src", file), "utf8");
  const count = source.match(/data-native-preview-blocker="true"/g)?.length ?? 0;
  if (count < expectedCount) {
    throw new Error(`${file} must explicitly mark ${expectedCount} native preview blocker(s), found ${count}`);
  }
}

if (!readFileSync(join(root, "src", "components", "ChatSearchPopover.tsx"), "utf8").includes('<SheetDialog title="Command palette"')) {
  throw new Error("The command palette must retain SheetDialog's focus trap and native preview blocker");
}

if (!previewPanel.includes('data-native-preview-blocker="open"')) {
  throw new Error("Inspector overflow must block native preview composition only while open");
}

for (const needle of [
  ".chat-body.inspector-stacked",
  "min-width: 360px",
  "@container preview-panel (max-width: 439px)",
  ".workspace-code-layout",
  ".preview-overflow",
]) {
  if (!styles.includes(needle)) {
    throw new Error(`Inspector responsive layout is missing: ${needle}`);
  }
}

for (const needle of [
  'data-testid="preview-browser-bar"',
  'data-testid="preview-browser-tabs"',
  'data-testid="preview-browser-url"',
  'data-testid="preview-browser-empty"',
  'data-testid="preview-native-browser"',
  'data-testid="preview-browser-setup"',
  "createPreviewWebview",
  "listenForPreviewWebviewNewTab",
  "new WebviewWindow",
  "@tauri-apps/api/webview",
  "@tauri-apps/api/webviewWindow",
  'storageMode={selectedPreviewSource === "url" ? browserStorageMode : "private"}',
  "setIgnoreCursorEvents(true)",
  "normalizeArtifactBrowserUrl",
]) {
  if (!previewPanel.includes(needle)) {
    throw new Error(`Artifact URL previews must include ${needle}`);
  }
}

for (const needle of [
  ".preview-native-browser",
  ".preview-native-browser-error",
]) {
  if (!styles.includes(needle)) {
    throw new Error(
      `styles.css must include ${needle} for native URL preview webviews`,
    );
  }
}

for (const needle of [
  "blankBrowserPreviewSelection()",
  'data-testid="open-artifact-browser"',
]) {
  if (!chatView.includes(needle)) {
    throw new Error(
      `ChatView must include manual artifact browser opener ${needle}`,
    );
  }
}

if (
  chatView.includes(
    "setPreviewSelection(latestPreviewSelection);\n    if (!artifactPanelOpen) setArtifactPanelOpen(activeId, true);",
  )
) {
  throw new Error(
    "Preview auto-open must not override collapsed artifact-panel state",
  );
}

if (
  !chatView.includes(
    "setDismissedPreviewKey(latestPreviewSelection.autoOpenKey ?? null)",
  )
) {
  throw new Error(
    "Collapsed artifact panel should dismiss new auto-preview selections instead of reopening",
  );
}

for (const needle of [".preview-open-btn", ".preview-open-btn svg"]) {
  if (!styles.includes(needle)) {
    throw new Error(
      `styles.css must include ${needle} for the manual artifact browser button`,
    );
  }
}

for (const needle of [
  "SIDEBAR_SECTION_PREVIEW_LIMIT",
  "session-more-btn",
  "MoreHorizontal",
]) {
  if (!sidebar.includes(needle)) {
    throw new Error(
      `Sidebar must include ${needle} for per-section ellipsis reveal`,
    );
  }
}

for (const needle of [
  "aria-expanded={sectionManuallyExpanded}",
  "next.delete(group.id)",
  "focusComposerSoon",
  'aria-haspopup="menu"',
  "Current checkout",
  "Isolated worktree",
]) {
  if (!sidebar.includes(needle)) {
    throw new Error(
      `Sidebar must include ${needle} for section overflow and new-chat behavior`,
    );
  }
}

if (sidebar.includes("new-chat-isolated") || sidebar.includes("<span>Isolated</span>")) {
  throw new Error("Isolated worktrees should be a New chat menu option, not a peer sidebar button");
}

for (const needle of [
  'openWorkspaceLauncher(projectFolder, "file_manager")',
  'label: "Mark all as read"',
  "unreadProjectSessions.length > 0",
  "projectFolderForSession(session) === projectFolder",
]) {
  if (!sidebar.includes(needle)) {
    throw new Error(`Sidebar project context menus must include ${needle}`);
  }
}

if (
  sidebar.includes("section-count") ||
  styles.includes(".section-count") ||
  sidebar.includes("Show more")
) {
  throw new Error(
    "Sidebar sections should use a centered ellipsis reveal instead of count badges or Show more text",
  );
}

if (
  styles.includes(".session-section-title:focus-within .section-actions-inline") ||
  !styles.includes(".section-actions-inline:focus-within")
) {
  throw new Error("Project actions should stay visible for their own keyboard focus, not a clicked section toggle");
}

if (
  !chatView.includes("messages.length === 0) focusComposer();") ||
  !chatView.includes('case "clear":')
) {
  throw new Error("New empty chats should focus the composer after creation");
}

for (const needle of [
  "struct DesktopProviders",
  "async fn refresh_provider_models",
  ".manage(DesktopProviders(providers))",
  "providers.refresh_all().await",
  "TrayIconBuilder::with_id",
  ".show_menu_on_left_click(false)",
  "TRAY_OPEN_ID => show_main_window(app)",
  "TRAY_QUIT_ID =>",
  "request_workspace_editor_leave(app, WorkspaceEditorLeaveAction::Quit)",
  "TrayIconEvent::Click",
  "WindowEvent::CloseRequested",
  "api.prevent_close()",
  ".hide()",
  "request_desktop_hide",
]) {
  if (!tauriLib.includes(needle)) {
    throw new Error(`Desktop background tray support must include ${needle}`);
  }
}

for (const needle of [
  "setup_native_menu",
  'SubmenuBuilder::new(app, "Milim")',
  'SubmenuBuilder::new(app, "File")',
  'SubmenuBuilder::new(app, "Edit")',
  'SubmenuBuilder::new(app, "View")',
  'SubmenuBuilder::new(app, "Window")',
  'SubmenuBuilder::new(app, "Help")',
  ".on_menu_event(handle_app_menu_event)",
  'const APP_MENU_EVENT: &str = "milim://menu-action"',
  "APP_MENU_QUIT_ID =>",
  "request_user_state_flush_then_exit(app)",
  "request_desktop_quit",
]) {
  if (!tauriLib.includes(needle)) {
    throw new Error(`Native app menu support must include ${needle}`);
  }
}

for (const permission of [
  "core:window:allow-close",
  "core:window:allow-hide",
  "core:window:allow-is-always-on-top",
  "core:window:allow-is-maximized",
  "core:window:allow-minimize",
  "core:window:allow-outer-position",
  "core:window:allow-scale-factor",
  "core:window:allow-set-badge-count",
  "core:window:allow-set-always-on-top",
  "core:window:allow-set-ignore-cursor-events",
  "core:window:allow-set-overlay-icon",
  "core:window:allow-set-position",
  "core:window:allow-set-size",
  "core:window:allow-show",
  "core:window:allow-start-dragging",
  "core:window:allow-start-resize-dragging",
  "core:window:allow-toggle-maximize",
  "core:webview:allow-create-webview-window",
  "core:webview:allow-set-webview-position",
  "core:webview:allow-set-webview-size",
  "core:webview:allow-set-webview-zoom",
  "core:webview:allow-webview-close",
]) {
  if (!capabilities.permissions.includes(permission)) {
    throw new Error(`Default Tauri capabilities must include ${permission}`);
  }
}

// Only the main app webview gets app and core commands. Child preview
// webviews share the main window, so the capability must match the webview
// label rather than the window label.
if (
  JSON.stringify(capabilities.webviews) !== JSON.stringify(["main"]) ||
  capabilities.windows !== undefined ||
  capabilities.remote !== undefined
) {
  throw new Error("Default Tauri capability must target only the main webview");
}
for (const permission of [
  "core:window:allow-create",
  "core:webview:allow-create-webview",
]) {
  if (capabilities.permissions.includes(permission)) {
    throw new Error(`Default Tauri capabilities must not include unused ${permission}`);
  }
}

const handlerBody = tauriLib.match(/generate_handler!\[([\s\S]*?)\]\)/)?.[1];
if (!handlerBody) throw new Error("lib.rs must register commands with generate_handler!");
const registeredCommands = handlerBody
  .split(",")
  .map((entry) => entry.trim().split("::").pop())
  .filter(Boolean);
const manifestBody = tauriBuildScript.match(/APP_COMMANDS: &\[&str\] = &\[([\s\S]*?)\];/)?.[1];
if (!manifestBody) throw new Error("build.rs must declare APP_COMMANDS for the Tauri app manifest");
const manifestCommands = [...manifestBody.matchAll(/"([a-z0-9_]+)"/g)].map((match) => match[1]);
if (
  JSON.stringify([...registeredCommands].sort()) !==
  JSON.stringify([...manifestCommands].sort())
) {
  throw new Error("build.rs APP_COMMANDS must list exactly the commands in generate_handler!");
}
if (!tauriBuildScript.includes(".app_manifest(tauri_build::AppManifest::new().commands(APP_COMMANDS))")) {
  throw new Error("build.rs must pass APP_COMMANDS to the Tauri app manifest");
}
for (const command of registeredCommands) {
  const permission = `allow-${command.replaceAll("_", "-")}`;
  if (!capabilities.permissions.includes(permission)) {
    throw new Error(`Main capability must grant ${permission}`);
  }
}

for (const needle of [
  "getCurrentWindow",
  "isAlwaysOnTop",
  "setAlwaysOnTop",
  "milim.window.alwaysOnTop",
  'data-testid="pin-window"',
  "startWindowDrag",
  'shortcutMatchesEvent("Mod+W", event)',
  "getCurrentWindow().close()",
  "data-tauri-drag-region",
  "onMouseDown={startWindowDrag}",
  'data-testid="app-menu-trigger"',
  'aria-haspopup="menu"',
  "aria-pressed={pinned}",
  "toggleAlwaysOnTop",
]) {
  if (!topBar.includes(needle)) {
    throw new Error(`TopBar must include ${needle}`);
  }
}

for (const needle of [
  "getCurrentWindow",
  "startDragging",
  "INTERACTIVE_TITLEBAR_SELECTOR",
  "event.button !== 0",
  "target.closest(INTERACTIVE_TITLEBAR_SELECTOR)",
]) {
  if (!windowDrag.includes(needle)) {
    throw new Error(`Shared window drag helper must include ${needle}`);
  }
}

for (const needle of [
  "minimize",
  "toggleMaximize",
  "requestDesktopHide",
  'act("Hiding window", requestDesktopHide)',
  "pushNotice",
  "isMaximized",
  "onResized",
]) {
  if (!windowControls.includes(needle)) {
    throw new Error(`WindowControls must include ${needle}`);
  }
}

for (const needle of [
  "startResizeDragging",
  '"North"',
  '"South"',
  '"East"',
  '"West"',
  '"NorthEast"',
  '"NorthWest"',
  '"SouthEast"',
  '"SouthWest"',
]) {
  if (!resizeHandles.includes(needle)) {
    throw new Error(`ResizeHandles must include ${needle}`);
  }
}

if (!styles.includes(".icon-btn.active")) {
  throw new Error(
    "styles.css must include active icon button styling for the pinned title-bar control",
  );
}
