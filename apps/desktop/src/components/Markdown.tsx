import { Children, isValidElement, memo, useEffect, useId, useLayoutEffect, useMemo, useRef, useState, type ComponentProps, type MouseEvent, type ReactNode } from "react";
import { createPortal } from "react-dom";
import ReactMarkdown from "react-markdown";
import rehypeRaw from "rehype-raw";
import rehypeSanitize from "rehype-sanitize";
import remarkGfm from "remark-gfm";
import { openExternalUrl, type ChatArtifact } from "../api";
import { extractArtifactsFromContent, isPreviewableArtifact } from "../lib/artifacts";
import {
  approveRemoteContent,
  classifyMarkdownImageSource,
  isRemoteContentApproved,
  markdownLinkTarget,
} from "../lib/markdownUrls";
import { markPerfRender } from "../lib/perf";
import { highlightSyntax, type SyntaxNode } from "../lib/syntaxHighlight";
import { CodeBlock } from "./CodeBlock";
import { ExternalLink, Image as ImageIcon } from "./icons";
import { MermaidDiagram } from "./MermaidDiagram";

type MarkdownRehypePlugins = NonNullable<ComponentProps<typeof ReactMarkdown>["rehypePlugins"]>;
type MarkdownProps = {
  content: string;
  previewArtifacts?: ChatArtifact[];
  onOpenPreview?: (artifact: ChatArtifact) => void;
  highlight?: boolean;
  allowHtml?: boolean;
  previewArtifactsStreaming?: boolean;
  collapseArtifacts?: boolean;
  renderMermaid?: boolean;
  sourceLinks?: boolean;
  /**
   * Remote images wait for a click by default, because loading one sends a
   * request the reader did not make. `"auto"` is for surfaces whose content
   * the model did not write, such as GitHub pull request bodies.
   */
  remoteImages?: "click" | "auto";
};

type MarkdownRehypePlugin = MarkdownRehypePlugins[number];
type HastNode = SyntaxNode;
const useClientLayoutEffect = typeof window === "undefined" ? useEffect : useLayoutEffect;

function codeBlockText(children: ReactNode): string {
  return Children.toArray(children)
    .map((child) => {
      if (typeof child === "string" || typeof child === "number") return String(child);
      if (!isValidElement(child)) return "";
      return codeBlockText((child.props as { children?: ReactNode }).children);
    })
    .join("");
}

function normalizedCodeText(text: string): string {
  return text.replace(/\s+$/g, "");
}

function previewArtifactForCodeText(text: string, artifacts: ChatArtifact[]): ChatArtifact | undefined {
  return artifacts.find((artifact) => normalizedCodeText(artifact.content) === text);
}

function classNames(value: unknown): string[] {
  if (typeof value === "string") return value.split(/\s+/).filter(Boolean);
  if (Array.isArray(value)) return value.flatMap(classNames);
  return [];
}

function codeBlockLanguage(children: ReactNode): string | null {
  for (const child of Children.toArray(children)) {
    if (!isValidElement(child)) continue;
    for (const className of classNames((child.props as { className?: unknown }).className)) {
      const language = className.match(/^(?:language|lang)-(.+)$/)?.[1]?.toLowerCase();
      if (language) return language;
    }
    const nested = codeBlockLanguage((child.props as { children?: ReactNode }).children);
    if (nested) return nested;
  }
  return null;
}

export function hasClosedMermaidFence(content: string): boolean {
  let marker: { char: "`" | "~"; length: number } | null = null;
  for (const line of content.split(/\r?\n/)) {
    if (!marker) {
      const opening = line.match(/^\s*((?:`{3,})|(?:~{3,}))\s*mermaid(?:\s+.*)?$/i)?.[1];
      if (opening) marker = { char: opening[0] as "`" | "~", length: opening.length };
      continue;
    }
    const closing = line.trim();
    if (closing.length >= marker.length && [...closing].every((char) => char === marker?.char)) return true;
  }
  return false;
}

function textContent(node: HastNode | undefined): string {
  if (!node) return "";
  if (node.type === "text") return node.value ?? "";
  return (node.children ?? []).map(textContent).join("");
}

function languageFromCode(node: HastNode): string | null {
  for (const className of classNames(node.properties?.className)) {
    const language = className.match(/^(?:language|lang)-(.+)$/)?.[1]?.toLowerCase();
    if (language) return language;
  }
  return null;
}

function selectedHighlightPlugin() {
  return (tree: HastNode) => {
    visit(tree);
  };

  function visit(node: HastNode): void {
    if (node.type === "element" && node.tagName === "pre") highlightPre(node);
    for (const child of node.children ?? []) visit(child);
  }

  function highlightPre(pre: HastNode): void {
    const code = pre.children?.find((child) => child.type === "element" && child.tagName === "code");
    if (!code) return;
    const language = languageFromCode(code);
    const highlighted = highlightSyntax(language, textContent(code));
    if (!highlighted) return;
    code.children = highlighted.children;
    code.properties = {
      ...code.properties,
      className: Array.from(new Set(["hljs", ...classNames(code.properties?.className)])),
    };
  }
}

const highlightRehypePlugins = [selectedHighlightPlugin as MarkdownRehypePlugin] satisfies MarkdownRehypePlugins;
const safeHtmlRehypePlugins = [rehypeRaw, rehypeSanitize] satisfies MarkdownRehypePlugins;
const safeHtmlHighlightRehypePlugins = [
  rehypeRaw,
  rehypeSanitize,
  selectedHighlightPlugin as MarkdownRehypePlugin,
] satisfies MarkdownRehypePlugins;

type MdastNode = { type: string; value?: string; children?: MdastNode[] };

const DISCLOSURE_TAG = /<\/?([a-zA-Z][\w-]*)([^>]*)>/g;
const DISCLOSURE_OPEN_ATTRIBUTE = /^\s*(?:open(?:\s*=\s*(?:"open"|'open'|open|""|''))?)?\s*$/i;

/**
 * True when raw HTML contains only `<details>`/`<summary>` tags (with at most
 * a bare `open` on details) plus text. Runtimes such as Codex emit these for
 * collapsible work summaries; everything else stays literal text in chat.
 */
export function isDisclosureOnlyHtml(html: string): boolean {
  if (/<!--|<!|<\?/.test(html)) return false;
  let sawTag = false;
  for (const match of html.matchAll(DISCLOSURE_TAG)) {
    sawTag = true;
    const tag = match[1].toLowerCase();
    const closing = match[0].startsWith("</");
    const attributes = match[2];
    if (tag === "summary") {
      if (attributes.trim()) return false;
    } else if (tag === "details") {
      if (closing ? attributes.trim() : !DISCLOSURE_OPEN_ATTRIBUTE.test(attributes)) return false;
    } else {
      return false;
    }
  }
  // A stray `<` that is not part of an allowed tag keeps the node literal.
  return sawTag && !/<(?![/]?(?:details|summary)\b)/i.test(html);
}

export function containsDisclosureHtml(content: string): boolean {
  return /<details[\s>]/i.test(content);
}

/** Turns every raw HTML node except disclosure-only ones into literal text. */
function remarkDisclosureHtmlOnly() {
  return (tree: MdastNode) => {
    const visit = (node: MdastNode) => {
      for (const child of node.children ?? []) {
        if (child.type === "html" && !isDisclosureOnlyHtml(child.value ?? "")) child.type = "text";
        visit(child);
      }
    };
    visit(tree);
  };
}

const defaultRemarkPlugins = [remarkGfm];
const disclosureRemarkPlugins = [remarkGfm, remarkDisclosureHtmlOnly];
const disclosureRehypePlugins = [rehypeRaw] satisfies MarkdownRehypePlugins;
const disclosureHighlightRehypePlugins = [
  rehypeRaw,
  selectedHighlightPlugin as MarkdownRehypePlugin,
] satisfies MarkdownRehypePlugins;

function disclosureDepthChange(line: string): number {
  const opens = line.match(/<details[\s>]/gi)?.length ?? 0;
  const closes = line.match(/<\/details\s*>/gi)?.length ?? 0;
  return opens - closes;
}

export function parseMarkdownIntoBlocks(content: string): string[] {
  const lines = content.match(/[^\n]*(?:\n|$)/g)?.filter(Boolean) ?? [];
  const blocks: string[] = [];
  let current: string[] = [];
  let inFence = false;
  // Keep a `<details>` disclosure and its `</details>` in one block so it renders whole.
  let disclosureDepth = 0;

  const push = () => {
    const block = current.join("").trimEnd();
    if (block.trim()) blocks.push(block);
    current = [];
  };

  for (const line of lines) {
    current.push(line);
    if (/^\s*(```|~~~)/.test(line)) inFence = !inFence;
    else if (!inFence) disclosureDepth = Math.max(0, disclosureDepth + disclosureDepthChange(line));
    if (!inFence && disclosureDepth === 0 && line.trim() === "") push();
  }
  push();
  return blocks;
}

export function isHttpHref(href: string | undefined): href is string {
  return Boolean(href && /^https?:\/\//i.test(href));
}

export function sourceLinkDetails(
  href: string | undefined,
): { host: string; path: string } | null {
  if (!isHttpHref(href)) return null;
  try {
    const url = new URL(href);
    const host = url.hostname.replace(/^www\./i, "");
    return { host, path: url.pathname === "/" ? host : `${host}${url.pathname}` };
  } catch {
    return null;
  }
}

/** Every Markdown link click is handled here; the webview never navigates. */
function openMarkdownLink(event: MouseEvent<HTMLAnchorElement>, href: string | undefined): void {
  event.preventDefault();
  // `auxclick` also fires for the right button, which only opens the context menu.
  if (event.type === "auxclick" && event.button !== 1) return;
  const target = markdownLinkTarget(href);
  if (target.kind === "external") {
    void openExternalUrl(target.url).catch((error) => console.warn("failed to open link", error));
  } else if (target.kind === "fragment") {
    const scope = event.currentTarget.closest(".md") ?? document;
    const anchor = Array.from(scope.querySelectorAll("[id]")).find((element) => element.id === target.id)
      ?? document.getElementById(target.id);
    anchor?.scrollIntoView({ block: "nearest" });
  }
}

type MarkdownImageProps = {
  src?: string;
  alt?: string;
  title?: string;
  width?: number | string;
  height?: number | string;
};

function RemoteImage({ host, src, alt, title, width, height }: MarkdownImageProps & { host: string; src: string }) {
  const approvalKey = `image:${src}`;
  const [requested, setRequested] = useState(() => isRemoteContentApproved(approvalKey));
  const [failed, setFailed] = useState(false);
  if (requested && !failed) {
    return (
      <img
        src={src}
        alt={alt ?? ""}
        title={title}
        width={width}
        height={height}
        referrerPolicy="no-referrer"
        onError={() => setFailed(true)}
      />
    );
  }
  return (
    <span className="md-remote-image" data-testid="md-remote-image">
      <button
        type="button"
        title={src}
        aria-label={`${failed ? "Retry loading" : "Load"} image from ${host}`}
        onClick={(event) => {
          // The image may sit inside a link; loading it must not follow that link.
          event.preventDefault();
          event.stopPropagation();
          approveRemoteContent(approvalKey);
          setFailed(false);
          setRequested(true);
        }}
      >
        <ImageIcon size={12} aria-hidden="true" />
        {failed ? "Retry image" : "Load image"}
      </button>
      <span className="md-remote-image-host" dir="ltr">{host}</span>
      {failed
        ? <span className="md-remote-image-alt">Could not load</span>
        : alt ? <span className="md-remote-image-alt">{alt}</span> : null}
    </span>
  );
}

function MarkdownImage({ remoteImages, ...image }: MarkdownImageProps & { remoteImages: "click" | "auto" }) {
  const source = classifyMarkdownImageSource(image.src);
  if (source.kind === "blocked" || !image.src) return image.alt ? <span>{image.alt}</span> : null;
  if (source.kind === "remote" && remoteImages === "click") {
    // Keyed by URL: a click approves one image, and a different URL that later
    // renders in the same position must start from the placeholder again.
    return <RemoteImage key={image.src} {...image} src={image.src} host={source.host} />;
  }
  return (
    <img
      src={image.src}
      alt={image.alt ?? ""}
      title={image.title}
      width={image.width}
      height={image.height}
      referrerPolicy={source.kind === "remote" ? "no-referrer" : undefined}
    />
  );
}

function SourceLink({
  children,
  href,
  label,
  source,
}: {
  children: ReactNode;
  href: string;
  label: string;
  source: { host: string; path: string };
}) {
  const [previewOpen, setPreviewOpen] = useState(false);
  const linkRef = useRef<HTMLAnchorElement>(null);
  const previewRef = useRef<HTMLSpanElement>(null);
  const previewId = useId();

  useClientLayoutEffect(() => {
    if (!previewOpen) return;

    function positionPreview() {
      const link = linkRef.current;
      const preview = previewRef.current;
      if (!link || !preview) return;
      const linkRect = link.getBoundingClientRect();
      const previewRect = preview.getBoundingClientRect();
      const margin = 12;
      const gap = 6;
      const left = Math.min(
        Math.max(margin, linkRect.left),
        Math.max(margin, window.innerWidth - previewRect.width - margin),
      );
      const below = linkRect.bottom + gap;
      const top = below + previewRect.height <= window.innerHeight - margin
        ? below
        : Math.max(margin, linkRect.top - previewRect.height - gap);
      preview.style.left = `${left}px`;
      preview.style.top = `${top}px`;
    }

    positionPreview();
    window.addEventListener("resize", positionPreview);
    window.addEventListener("scroll", positionPreview, true);
    return () => {
      window.removeEventListener("resize", positionPreview);
      window.removeEventListener("scroll", positionPreview, true);
    };
  }, [previewOpen]);

  return (
    <span className="md-source">
      <a
        ref={linkRef}
        className="md-source-link"
        href={href}
        target="_blank"
        rel="noreferrer"
        aria-label={`${label}, ${source.host}, opens in browser`}
        aria-describedby={previewOpen ? previewId : undefined}
        onClick={(event) => openMarkdownLink(event, href)}
        onAuxClick={(event) => openMarkdownLink(event, href)}
        onFocus={() => setPreviewOpen(true)}
        onBlur={() => setPreviewOpen(false)}
        onMouseEnter={() => setPreviewOpen(true)}
        onMouseLeave={() => {
          if (document.activeElement !== linkRef.current) setPreviewOpen(false);
        }}
      >
        <span>{children}</span>
        <span className="md-source-host" aria-hidden="true">{source.host}</span>
        <ExternalLink size={10} aria-hidden="true" />
      </a>
      {previewOpen && typeof document !== "undefined"
        ? createPortal(
            <span ref={previewRef} id={previewId} className="md-source-preview" role="tooltip">
              <strong>{label}</strong>
              <span>{source.host}</span>
              <code dir="ltr">{source.path}</code>
            </span>,
            document.body,
          )
        : null}
    </span>
  );
}

function MarkdownBody({
  content,
  previewArtifacts,
  onOpenPreview,
  highlight = true,
  allowHtml = false,
  previewArtifactsStreaming = false,
  collapseArtifacts = true,
  renderMermaid = false,
  sourceLinks = false,
  remoteImages = "click",
}: MarkdownProps) {
  const effectivePreviewArtifacts = useMemo(
    () =>
      collapseArtifacts
        ? previewArtifacts?.length
          ? previewArtifacts
          : extractArtifactsFromContent(content).filter(isPreviewableArtifact)
        : [],
    [collapseArtifacts, content, previewArtifacts],
  );

  const disclosureHtml = !allowHtml && containsDisclosureHtml(content);

  return (
    <ReactMarkdown
      remarkPlugins={disclosureHtml ? disclosureRemarkPlugins : defaultRemarkPlugins}
      rehypePlugins={
        allowHtml
          ? highlight
            ? safeHtmlHighlightRehypePlugins
            : safeHtmlRehypePlugins
          : disclosureHtml
            ? highlight
              ? disclosureHighlightRehypePlugins
              : disclosureRehypePlugins
            : highlight
              ? highlightRehypePlugins
              : undefined
      }
      components={{
        pre: ({ children }) => {
          const text = normalizedCodeText(codeBlockText(children));
          const previewArtifact = previewArtifactForCodeText(text, effectivePreviewArtifacts);
          if (!previewArtifact && !text.trim()) return null;
          if (renderMermaid && hasClosedMermaidFence(content) && codeBlockLanguage(children) === "mermaid") {
            return <MermaidDiagram source={text} />;
          }
          return (
            <CodeBlock previewArtifact={previewArtifact} previewStreaming={Boolean(previewArtifact && previewArtifactsStreaming)} onOpenPreview={onOpenPreview}>
              {children}
            </CodeBlock>
          );
        },
        a: ({ children, href }) => {
          const source = sourceLinks ? sourceLinkDetails(href) : null;
          if (!source || !href) {
            return (
              <a
                href={href}
                target="_blank"
                rel="noreferrer"
                onClick={(event) => openMarkdownLink(event, href)}
                onAuxClick={(event) => openMarkdownLink(event, href)}
              >
                {children}
              </a>
            );
          }
          const label = codeBlockText(children).trim() || source.host;
          return (
            <SourceLink href={href} label={label} source={source}>{children}</SourceLink>
          );
        },
        img: ({ src, alt, title, width, height }) => (
          <MarkdownImage src={src} alt={alt} title={title} width={width} height={height} remoteImages={remoteImages} />
        ),
        // `<picture><source srcset>` would fetch around the image gate.
        ...(remoteImages === "click" ? { source: () => null } : {}),
      }}
    >
      {content}
    </ReactMarkdown>
  );
}

/** Render chat text as GitHub-flavored markdown with syntax-highlighted
 *  code blocks. Memoized so re-renders during streaming stay cheap. */
export const Markdown = memo(function Markdown(props: MarkdownProps) {
  markPerfRender("Markdown");
  return (
    <div className="md">
      <MarkdownBody {...props} />
    </div>
  );
});

const MemoizedMarkdownBlock = memo(function MemoizedMarkdownBlock(props: MarkdownProps) {
  markPerfRender("MarkdownBlock");
  return <MarkdownBody {...props} />;
});

export const MemoizedMarkdown = memo(function MemoizedMarkdown(props: MarkdownProps) {
  markPerfRender("MemoizedMarkdown");
  const blocks = useMemo(() => parseMarkdownIntoBlocks(props.content), [props.content]);
  return (
    <div className="md">
      {blocks.map((block, index) => (
        <MemoizedMarkdownBlock {...props} content={block} key={index} />
      ))}
    </div>
  );
});
