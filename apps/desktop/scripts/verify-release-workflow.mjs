import { readFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const appRoot = fileURLToPath(new URL("..", import.meta.url));
const repoRoot = join(appRoot, "..", "..");
const releaseWorkflow = readFileSync(
  process.env.MILIM_RELEASE_WORKFLOW_PATH || join(repoRoot, ".github", "workflows", "release.yml"),
  "utf8",
);
const ciWorkflow = readFileSync(process.env.MILIM_CI_WORKFLOW_PATH || join(repoRoot, ".github", "workflows", "ci.yml"), "utf8");
const nightlyWorkflow = readFileSync(
  process.env.MILIM_NIGHTLY_WORKFLOW_PATH || join(repoRoot, ".github", "workflows", "nightly.yml"),
  "utf8",
);
const siteWorkflow = readFileSync(
  process.env.MILIM_SITE_WORKFLOW_PATH || join(repoRoot, ".github", "workflows", "site.yml"),
  "utf8",
);
const desktopPackage = JSON.parse(readFileSync(join(appRoot, "package.json"), "utf8"));
const runtimeEvidenceJobStart = releaseWorkflow.indexOf("\n  runtime-evidence:");
const runtimeEvidenceJobEnd = releaseWorkflow.indexOf("\n  desktop:", runtimeEvidenceJobStart);
if (runtimeEvidenceJobStart < 0 || runtimeEvidenceJobEnd < 0) throw new Error("Release workflow must include runtime-evidence before desktop packaging");
const runtimeEvidenceJob = releaseWorkflow.slice(runtimeEvidenceJobStart, runtimeEvidenceJobEnd);

const expectedArtifacts = [
  { artifact: "macos-universal", os: "macos-latest", args: "--target universal-apple-darwin --bundles app,dmg" },
  { artifact: "windows-x64", os: "windows-latest", args: "" },
];

const checkoutReleaseTagRef = "ref: refs/tags/${{ env.MILIM_RELEASE_TAG }}";

for (const artifact of expectedArtifacts) {
  assertIncludes(releaseWorkflow, matrixRow(artifact), "release workflow matrix");
}

for (const needle of [
  "create-draft-release:",
  "Create or update draft release",
  'gh release create "${MILIM_RELEASE_TAG}"',
  'gh release edit "${MILIM_RELEASE_TAG}"',
  "--json isDraft --jq",
  "Refusing to edit published release",
  "Refusing to upload assets to published release",
  "node scripts/generate-release-notes.mjs --output release-notes.md",
  "--notes-file apps/desktop/release-notes.md",
  "--verify-tag",
  "needs: create-draft-release",
  "Checkout release tag",
  checkoutReleaseTagRef,
  "save-if: false",
  "Require macOS signing secrets",
  "::error::Missing required macOS signing secret",
  "Build macOS app and DMG",
  "pnpm -C apps/desktop tauri build ${{ matrix.args }}",
  "pnpm -C apps/desktop tauri build --no-bundle",
  "node scripts/smoke-release-binary.mjs",
  "node scripts/stage-portable-release-artifact.mjs",
  "node tests/tauri-upgrade-smoke.mjs",
  "name: windows-upgrade-proof",
  "path: apps/desktop/tester-artifacts/release-upgrade",
  "node scripts/generate-release-manifest.mjs",
  "node scripts/verify-release-manifest.mjs",
  pinned("actions/upload-artifact"),
  "release-manifest-${{ matrix.artifact }}",
  "updater-checksums-${{ matrix.artifact }}",
  pinned("actions/download-artifact"),
  "node apps/desktop/scripts/merge-release-manifests.mjs release-manifests release-published",
  "milim-windows-x64-portable.exe",
  "milim-macos-universal.dmg",
  "cat release-checksums/*.sha256 | sort -k2 > release-published/SHA256SUMS.txt",
  'gh release upload "${MILIM_RELEASE_TAG}" release-published/manifest.json release-published/SHA256SUMS.txt --repo "${GITHUB_REPOSITORY}"',
]) {
  assertIncludes(releaseWorkflow, needle, "release workflow");
}

for (const needle of [
  "ubuntu-latest, args:",
  "linux-x64",
  "--include-linux",
  "verify:native-prompt",
  "verify:native-vad",
  "verify:native-tts",
  "verify-release-download-set",
  "verify-downloaded-release-artifact",
  "QA_EVIDENCE",
  "HANDOFF.md",
  "tauri-apps/tauri-action@v0",
  'gh release download "${MILIM_RELEASE_TAG}" --repo "${GITHUB_REPOSITORY}" --pattern "*.sha256" --dir release-checksums',
  "cat release-checksums/*.sha256 | sort -k2 > SHA256SUMS.txt",
  'gh release upload "${{ env.MILIM_RELEASE_TAG }}" src-tauri/target/release/bundle/portable/*.exe --clobber',
  'gh release upload "${{ env.MILIM_RELEASE_TAG }}" src-tauri/target/release/bundle/portable/*.exe.sha256 --clobber',
  "--clobber",
]) {
  assertNotIncludes(releaseWorkflow, needle, "release workflow");
}
assertLineOccurrences(releaseWorkflow, "      - run: pnpm -C apps/desktop verify", 0, "release workflow");

assertEveryMutationGuarded(releaseWorkflow, "gh release edit", "--json isDraft --jq", "release edits");
assertEveryMutationGuarded(releaseWorkflow, "gh release upload", "--json isDraft --jq", "release uploads");
assertIncludes(siteWorkflow, "on:\n  pull_request:\n  push:", "site workflow pull request trigger");
assertOccurrences(siteWorkflow, '- "VERSION"', 1, "site workflow version trigger");

for (const job of ["create-draft-release", "desktop"]) {
  const start = releaseWorkflow.indexOf(`\n  ${job}:`);
  const nextJob = /\n  [a-z][a-z-]*:/.exec(releaseWorkflow.slice(start + 1));
  const end = nextJob ? start + 1 + nextJob.index : -1;
  const steps = releaseWorkflow.slice(start, end < 0 ? undefined : end);
  assertBefore(steps, checkoutReleaseTagRef, "Validate release tag", `${job} checkout before version validation`);
}
assertBefore(releaseWorkflow, "Generate release notes", "Create or update draft release", "release workflow notes");
assertBefore(releaseWorkflow, checkoutReleaseTagRef, "Require macOS signing secrets", "release workflow signing preflight");
assertBefore(releaseWorkflow, "Require macOS signing secrets", "Build macOS app and DMG", "release workflow signing preflight");
assertBefore(releaseWorkflow, "pnpm -C apps/desktop tauri build --no-bundle", "node scripts/smoke-release-binary.mjs", "release workflow launch smoke");
assertBefore(releaseWorkflow, "node scripts/stage-portable-release-artifact.mjs", "node tests/tauri-upgrade-smoke.mjs", "release workflow upgrade candidate");
assertBefore(releaseWorkflow, "node tests/tauri-upgrade-smoke.mjs", "Upload Windows direct download alias", "release workflow upgrade gate");
assertNotIncludes(releaseWorkflow, "continue-on-error:", "release workflow fail-closed gates");
assertBefore(releaseWorkflow, "node scripts/stage-portable-release-artifact.mjs", "node scripts/generate-release-manifest.mjs", "release workflow manifest");
assertBefore(releaseWorkflow, "node scripts/generate-release-manifest.mjs", "node scripts/verify-release-manifest.mjs", "release workflow manifest");
assertBefore(releaseWorkflow, "node scripts/verify-release-manifest.mjs", "Upload release manifest artifact", "release workflow manifest");
assertBefore(releaseWorkflow, "desktop:", "publish-release-checksums:", "release workflow checksums");
assertIncludes(
  siteWorkflow,
  "if: github.event_name == 'pull_request' || github.ref != 'refs/heads/main'",
  "site build workflow",
);
assertIncludes(
  siteWorkflow,
  "if: github.event_name != 'pull_request' && github.ref == 'refs/heads/main'",
  "site deploy workflow",
);
assertNotIncludes(siteWorkflow, "needs: check", "site workflow");

for (const needle of [
  "pull_request:",
  "cargo clippy --manifest-path apps/desktop/src-tauri/Cargo.toml --all-targets -- -D warnings",
  "cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml",
  "pnpm -C apps/desktop verify:frontend",
  "name: Desktop Windows close-to-tray",
  "pnpm -C apps/desktop test:tauri-window-close",
]) {
  assertIncludes(ciWorkflow, needle, "CI workflow");
}
assertIncludes(
  ciWorkflow,
  "      - name: Generated control contract\n        if: matrix.os == 'ubuntu-latest'\n        run: cargo run --manifest-path Cargo.toml -p milim-control-contract --bin generate-control-contract -- --check",
  "CI control contract ownership",
);
assertNotIncludes(ciWorkflow, "      - run: pnpm -C apps/desktop verify\n", "CI workflow");
assertNotIncludes(ciWorkflow, "            . -> target", "CI frontend cache");
for (const line of [
  "  pull_request:",
  "  push:",
  "    branches: [main]",
  "  workflow_dispatch:",
]) {
  assertLineOccurrences(ciWorkflow, line, 1, "CI workflow trigger");
}
assertIncludes(ciWorkflow, "on:\n  pull_request:\n  push:\n    branches: [main]\n", "CI workflow trigger");
for (const needle of [
  "name: Rust MSRV",
  "toolchain: ${{ steps.msrv.outputs.version }}",
  "cargo check --workspace --all-targets --locked",
  "name: Dependency audit",
  "cargo install cargo-audit --locked",
  "cargo audit --file Cargo.lock",
  "cargo audit --file apps/desktop/src-tauri/Cargo.lock",
  "node apps/desktop/scripts/verify-lockfile-drift.mjs",
]) {
  assertIncludes(ciWorkflow, needle, "CI workflow");
}
assertNotIncludes(ciWorkflow, "--deny warnings", "CI dependency audit");
assertNotIncludes(ciWorkflow, "schedule:", "CI workflow");
for (const needle of [
  "  push:\n    branches: [main]",
  "  workflow_dispatch:",
  "runs-on: windows-2022",
  "pnpm -C apps/desktop install --frozen-lockfile",
  "run: pnpm -C apps/desktop verify:tauri",
  "run: pnpm -C apps/desktop test:tauri-webview",
  "run: pnpm -C apps/desktop perf:suite",
]) {
  assertIncludes(nightlyWorkflow, needle, "nightly workflow");
}
assertBefore(nightlyWorkflow, "verify:tauri", "test:tauri-webview", "nightly workflow");
assertNotIncludes(nightlyWorkflow, "pull_request:", "nightly workflow");
assertNotIncludes(nightlyWorkflow, "schedule:", "desktop integration workflow");
assertNotIncludes(nightlyWorkflow, "perf:suite:enforce", "hosted-runner performance reporting");
assertNotIncludes(ciWorkflow, 'tags: ["v*"]', "CI workflow");
assertNotIncludes(ciWorkflow, "runtime-evidence:", "CI workflow");
assertLineOccurrences(releaseWorkflow, '    tags: ["v*"]', 1, "Release workflow trigger");
assertOccurrences(runtimeEvidenceJob, "tester-artifacts", 2, "Release runtime evidence paths");

assertEqual(
  desktopPackage.scripts["verify:runtime-conformance"],
  "node tests/runtime-conformance.mjs",
  "runtime conformance script",
);
assertEqual(
  desktopPackage.scripts["perf:canonical"],
  "npm run perf:release-build && node tests/tauri-dev-perf.mjs --binary",
  "canonical benchmark script",
);
assertEqual(desktopPackage.scripts["perf:tauri-dev"], "node tests/tauri-dev-perf.mjs", "Tauri dev benchmark script");
assertEqual(desktopPackage.scripts.test, "node tests/run-tests.mjs", "desktop test discovery script");
assertIncludes(desktopPackage.scripts["verify:frontend"], "npm run test &&", "frontend verification");
assertBefore(desktopPackage.scripts["verify:frontend"], "npm run build", "npm run verify:bundle-size", "frontend verification");
assertNotIncludes(desktopPackage.scripts["verify:frontend"], "cargo", "frontend verification");
assertNotIncludes(desktopPackage.scripts["verify:frontend"], "test:computer-use", "frontend verification");
assertEqual(
  desktopPackage.scripts.verify,
  "npm run verify:control-contract && npm run verify:frontend && npm run verify:native-tests",
  "default desktop verification",
);
assertNotIncludes(desktopPackage.scripts.verify, "verify:runtime-conformance", "default desktop verification");
assertNotIncludes(desktopPackage.scripts.verify, "perf:canonical", "default desktop verification");

for (const needle of [
  "name: Runtime evidence (Windows)",
  "runs-on: windows-2022",
  "permissions:\n      contents: read",
  checkoutReleaseTagRef,
  "pnpm -C apps/desktop install --frozen-lockfile",
  pinned("uses: actions/upload-artifact"),
]) {
  assertIncludes(runtimeEvidenceJob, needle, "runtime evidence job");
}
for (const line of [
  "        run: pnpm -C apps/desktop perf:canonical",
  "          MILIM_PERF_ARTIFACT_DIR: ${{ github.workspace }}/apps/desktop/tester-artifacts/runtime-evidence",
  pinned("        uses: actions/upload-artifact"),
  "          name: runtime-evidence-windows",
  "          path: apps/desktop/tester-artifacts/runtime-evidence",
  "          if-no-files-found: error",
]) {
  assertLineOccurrences(runtimeEvidenceJob, line, 1, "runtime evidence job");
}
assertLineOccurrences(runtimeEvidenceJob, "        if: always()", 1, "runtime evidence job");
assertNotIncludes(runtimeEvidenceJob, "verify:runtime-conformance", "runtime evidence job");
assertNotIncludes(runtimeEvidenceJob, "MILIM_CONFORMANCE_ARTIFACT_DIR", "runtime evidence job");
assertNotIncludes(runtimeEvidenceJob, "            . -> target", "runtime evidence cache");
assertBefore(
  runtimeEvidenceJob,
  "pnpm -C apps/desktop perf:canonical",
  pinned("actions/upload-artifact"),
  "runtime evidence job",
);

assertNotIncludes(ciWorkflow, "Optional feature smoke", "CI workflow");

console.log(`Release workflow smoke verified: ${expectedArtifacts.map((artifact) => `milim-${artifact.artifact}`).join(", ")}`);

function matrixRow({ os, args, artifact }) {
  return `- { os: ${os}, args: "${args}", artifact: "${artifact}" }`;
}

/** An action pinned to a full commit, whichever one: Dependabot moves it. */
function pinned(action) {
  const pattern = action.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  return new RegExp(`${pattern}@[0-9a-f]{40} # v\\d`);
}

function assertIncludes(text, needle, label) {
  const found = needle instanceof RegExp ? needle.test(text) : text.includes(needle);
  if (!found) throw new Error(`${label} must include ${needle}`);
}

function assertNotIncludes(text, needle, label) {
  if (text.includes(needle)) throw new Error(`${label} must not include ${needle}`);
}

function assertEqual(actual, expected, label) {
  if (actual !== expected) throw new Error(`${label} must equal ${expected}`);
}

function assertLineOccurrences(text, line, count, label) {
  const actual = text.split(/\r?\n/).filter((candidate) => (line instanceof RegExp ? line.test(candidate) : candidate === line)).length;
  if (actual !== count) {
    throw new Error(`${label} must contain ${count} exact line(s) ${line}; found ${actual}`);
  }
}

function assertBefore(text, first, second, label) {
  const indexOf = (needle) => (needle instanceof RegExp ? text.search(needle) : text.indexOf(needle));
  const firstIndex = indexOf(first);
  const secondIndex = indexOf(second);
  if (firstIndex < 0) throw new Error(`${label} must include ${first}`);
  if (secondIndex < 0) throw new Error(`${label} must include ${second}`);
  if (firstIndex >= secondIndex) throw new Error(`${label} must run ${first} before ${second}`);
}

function assertEveryMutationGuarded(text, mutation, guard, label) {
  let count = 0;
  let index = text.indexOf(mutation);
  while (index >= 0) {
    const stepStart = text.lastIndexOf("\n      - name:", index);
    const guardIndex = text.lastIndexOf(guard, index);
    if (guardIndex < stepStart) throw new Error(`${label} must check draft status before ${mutation}`);
    count += 1;
    index = text.indexOf(mutation, index + mutation.length);
  }
  if (!count) throw new Error(`${label} must include ${mutation}`);
}

function assertOccurrences(text, needle, expected, label) {
  const count = text.split(needle).length - 1;
  if (count !== expected) throw new Error(`${label} must include ${needle} exactly ${expected} times (found ${count})`);
}
