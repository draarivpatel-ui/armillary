import { highlight, tokenClass } from "../highlight";
import type { Block, Inline } from "./index";
import { classifyHref, imagePlaceholderText } from "./links";

/** Text escaping as React's server renderer writes it. */
export function escapeHtmlText(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#x27;");
}

function escapeHtmlAttribute(text: string): string {
  return escapeHtmlText(text);
}

function inlineHtml(nodes: Inline[]): string {
  return nodes
    .map((node) => {
      switch (node.type) {
        case "text":
          return escapeHtmlText(node.text);
        case "code":
          return `<code class="inline-code">${escapeHtmlText(node.text)}</code>`;
        case "bold":
          return `<strong>${inlineHtml(node.children)}</strong>`;
        case "italic":
          return `<em>${inlineHtml(node.children)}</em>`;
        case "link": {
          // Never an <a>: see links.ts. Only the label and a cleaned, visible copy of the target are shown.
          const target = classifyHref(node.href);
          const label = escapeHtmlText(node.text);
          const shown = target.safe ? target.url : target.display;
          const url = shown !== "" && shown !== node.text ? `<span class="folio-link__url"> (${escapeHtmlText(shown)})</span>` : "";
          if (!target.safe) return `${label}${url}`;
          return `<span class="folio-link">${label}${url}</span>`;
        }
        case "image": {
          // A text placeholder only: no <img>, no src, nothing is fetched.
          const alt = node.alt.trim();
          const label = alt === "" ? "Image" : `Image: ${alt}`;
          return `<span class="folio-image-placeholder" role="img" aria-label="${escapeHtmlAttribute(label)}">${escapeHtmlText(imagePlaceholderText(node.alt))}</span>`;
        }
      }
    })
    .join("");
}

function codeHtml(lang: string, source: string): string {
  const tokens = highlight(source, lang)
    .map((token) => {
      const className = tokenClass(token.kind);
      return `<span${className ? ` class="${className}"` : ""}>${escapeHtmlText(token.text)}</span>`;
    })
    .join("");
  return `<div class="folio-code" role="region" aria-label="Code snippet" data-lang="${escapeHtmlAttribute(lang || "text")}" tabindex="0"><pre><code>${tokens}</code></pre></div>`;
}

function checklistHtml(items: { text: string; done: boolean }[], label: string): string {
  const body = items
    .map((item) => {
      const checked = item.done ? ' checked=""' : "";
      return `<li class="folio-checklist__item"><input class="folio-checklist__box" type="checkbox" readOnly="" aria-label="${escapeHtmlAttribute(item.text)}" tabindex="-1"${checked}/><span class="folio-checklist__text">${escapeHtmlText(item.text)}</span></li>`;
    })
    .join("");
  return `<ul class="folio-checklist" role="list" aria-label="${escapeHtmlAttribute(label)}">${body}</ul>`;
}

/** Markdown as the same HTML the React renderer writes for a static export, without one React element per token. */
export function renderBlocksStaticHtml(blocks: Block[]): string {
  return blocks
    .map((block) => {
      switch (block.type) {
        case "heading": {
          const level = Math.min(6, block.level);
          return `<h${level} class="folio-md folio-md--h${block.level}">${inlineHtml(block.children)}</h${level}>`;
        }
        case "paragraph":
          return `<p class="folio-md folio-md--p">${inlineHtml(block.children)}</p>`;
        case "code":
          return codeHtml(block.lang, block.text);
        case "list": {
          const children = block.items.map((item) => `<li>${inlineHtml(item.children)}</li>`).join("");
          return block.ordered ? `<ol class="folio-md-list">${children}</ol>` : `<ul class="folio-md-list">${children}</ul>`;
        }
        case "checklist":
          return checklistHtml(block.items, "Checklist");
        case "quote":
          return `<blockquote class="folio-quote">${renderBlocksStaticHtml(block.blocks)}</blockquote>`;
        case "rule":
          return '<hr class="folio-rule"/>';
      }
    })
    .join("");
}
