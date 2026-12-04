// URL policy for model- and tool-authored Markdown. Rendering a remote image
// is a network request the reader never asked for, and its URL can carry
// anything the model saw, so remote images wait for a click. Links are routed
// by scheme instead of falling through to webview navigation.

/** Hosts the webview may load from without asking: previews and local media. */
const LOCAL_IMAGE_HOSTS = new Set(["127.0.0.1", "localhost", "[::1]", "asset.localhost"]);
// The webview's own origin differs by platform (`tauri://localhost`,
// `http://tauri.localhost`, a dev server), and `//host`, `/\host`, and
// `https:host` resolve differently against each. Resolving against both
// special schemes finds every reading in which the source leaves the app.
const RELATIVE_BASE_HOST = "milim-relative.invalid";
const RELATIVE_BASES = [`https://${RELATIVE_BASE_HOST}/`, `http://${RELATIVE_BASE_HOST}/`];
const APPROVAL_LIMIT = 500;

export type MarkdownImageSource =
  /** Loads without asking: embedded data, app assets, and loopback URLs. */
  | { kind: "local" }
  /** Leaves the device when loaded, so it waits for the reader's click. */
  | { kind: "remote"; host: string }
  /** Not an image the webview should request at all. */
  | { kind: "blocked" };

export function classifyMarkdownImageSource(src: string | null | undefined): MarkdownImageSource {
  const value = (src ?? "").trim();
  if (!value) return { kind: "blocked" };
  const readings = RELATIVE_BASES.map((base) => classifyAgainstBase(value, base));
  return readings.find((reading) => reading.kind === "remote")
    ?? readings.find((reading) => reading.kind === "blocked")
    ?? readings[0];
}

function classifyAgainstBase(value: string, base: string): MarkdownImageSource {
  let url: URL;
  try {
    url = new URL(value, base);
  } catch {
    return { kind: "blocked" };
  }
  switch (url.protocol) {
    case "data:":
    case "blob:":
    case "asset:":
      return { kind: "local" };
    case "http:":
    case "https:":
      // A path that stayed on the placeholder base is relative to the app.
      if (url.hostname === RELATIVE_BASE_HOST || LOCAL_IMAGE_HOSTS.has(url.hostname)) return { kind: "local" };
      return { kind: "remote", host: url.host };
    default:
      return { kind: "blocked" };
  }
}

export type MarkdownLinkTarget =
  | { kind: "external"; url: string }
  | { kind: "fragment"; id: string }
  | { kind: "ignored" };

/** Markdown links open HTTP(S) in the system browser and scroll to in-page
 *  anchors. Every other scheme and every relative path does nothing. */
export function markdownLinkTarget(href: string | null | undefined): MarkdownLinkTarget {
  const value = (href ?? "").trim();
  if (/^https?:\/\//i.test(value)) return { kind: "external", url: value };
  if (value.startsWith("#") && value.length > 1) {
    let id = value.slice(1);
    try {
      id = decodeURIComponent(id);
    } catch {
      // Keep the raw fragment when it is not valid percent-encoding.
    }
    return { kind: "fragment", id };
  }
  return { kind: "ignored" };
}

/**
 * True when Mermaid source could make the renderer fetch something: image
 * nodes, CSS `url()` in a theme override, or any URL. Escapes inside node
 * metadata, directives, and front matter can spell a URL without containing
 * one, so a backslash there counts too. Such diagrams render only on request.
 */
export function mermaidSourceReferencesExternal(source: string): boolean {
  // URL parsers drop tabs and newlines, so `ht<TAB>tps:` is still a URL.
  const compact = source.replace(/[\t\r\n]/g, "");
  if (/https?:\S|\/\/|\burl\s*\(|image-set\s*\(|\bimg\b\s*["']?\s*:/i.test(compact)) return true;
  const hasConfigSurface = /@\{|%%\s*\{/.test(source) || /^\s*---/.test(source);
  return hasConfigSurface && source.includes("\\");
}

const approvedRemoteContent = new Set<string>();

/** Remembers a remote image or diagram the reader chose to load, for this
 *  session only, so a virtualized row does not ask again when it remounts. */
export function approveRemoteContent(key: string): void {
  approvedRemoteContent.delete(key);
  approvedRemoteContent.add(key);
  if (approvedRemoteContent.size > APPROVAL_LIMIT) {
    const oldest = approvedRemoteContent.values().next().value;
    if (oldest !== undefined) approvedRemoteContent.delete(oldest);
  }
}

export function isRemoteContentApproved(key: string): boolean {
  return approvedRemoteContent.has(key);
}
