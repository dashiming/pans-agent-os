// Pans chat markdown renderer — ported from huggingface/chat-ui (Apache 2.0)
// marked + highlight.js (19 langs) + katex + DOMPurify sanitization.
// Synchronous: Pans renders completed task results (no streaming pipeline).
import { Marked } from "marked";
import hljs from "highlight.js/lib/core";
import javascript from "highlight.js/lib/languages/javascript";
import typescript from "highlight.js/lib/languages/typescript";
import json from "highlight.js/lib/languages/json";
import bash from "highlight.js/lib/languages/bash";
import shell from "highlight.js/lib/languages/shell";
import python from "highlight.js/lib/languages/python";
import go from "highlight.js/lib/languages/go";
import rust from "highlight.js/lib/languages/rust";
import java from "highlight.js/lib/languages/java";
import csharp from "highlight.js/lib/languages/csharp";
import cpp from "highlight.js/lib/languages/cpp";
import cLang from "highlight.js/lib/languages/c";
import xml from "highlight.js/lib/languages/xml";
import css from "highlight.js/lib/languages/css";
import scss from "highlight.js/lib/languages/scss";
import markdownLang from "highlight.js/lib/languages/markdown";
import yaml from "highlight.js/lib/languages/yaml";
import sql from "highlight.js/lib/languages/sql";
import plaintext from "highlight.js/lib/languages/plaintext";
import katex from "katex";
import "katex/dist/katex.min.css";
import "highlight.js/styles/github-dark.min.css";
import DOMPurify from "dompurify";

const languages = [
	["javascript", javascript], ["typescript", typescript], ["json", json],
	["bash", bash], ["shell", shell], ["python", python], ["go", go],
	["rust", rust], ["java", java], ["csharp", csharp], ["cpp", cpp],
	["c", cLang], ["xml", xml], ["html", xml], ["css", css], ["scss", scss],
	["markdown", markdownLang], ["yaml", yaml], ["sql", sql], ["plaintext", plaintext],
];
languages.forEach(function (pair) { hljs.registerLanguage(pair[0], pair[1]); });

const COLLAPSE_LINES = 14;

function escapeHtml(s) {
	return s.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
		.replaceAll('"', "&quot;").replaceAll("'", "&#039;");
}

// Split hljs-highlighted HTML into per-line HTML strings, keeping span state across newlines.
function splitHighlightedLines(html) {
	const lines = [];
	const stack = []; // { name, open }
	let cur = "";
	let i = 0;
	const closeTags = () => stack.slice().reverse().map((s) => `</${s.name}>`).join("");
	const openTags = () => stack.map((s) => s.open).join("");
	while (i < html.length) {
		const ch = html[i];
		if (ch === "<") {
			const end = html.indexOf(">", i);
			if (end === -1) { cur += html.slice(i); break; }
			const tag = html.slice(i, end + 1);
			if (tag.startsWith("</")) {
				const name = tag.slice(2, -1).trim().toLowerCase();
				for (let k = stack.length - 1; k >= 0; k--) {
					if (stack[k].name === name) { stack.splice(k, 1); break; }
				}
				cur += tag;
			} else {
				const selfClosing = tag.endsWith("/>") || /^<\s*(br|hr|img|input|meta|link)\b/i.test(tag);
				const name = ((tag.match(/^<\s*([a-zA-Z0-9-]+)/) || [])[1] || "span").toLowerCase();
				if (!selfClosing) stack.push({ name, open: tag });
				cur += tag;
			}
			i = end + 1;
		} else if (ch === "\n") {
			lines.push(cur + closeTags());
			cur = openTags();
			i++;
		} else {
			cur += ch;
			i++;
		}
	}
	lines.push(cur + closeTags());
	return lines;
}

// Code block: language label + copy button + foldable lines + clickable line numbers for highlight.
function renderCodeBlock(code, lang) {
	let highlighted;
	if (lang && hljs.getLanguage(lang)) {
		try {
			highlighted = hljs.highlight(code, { language: lang, ignoreIllegals: true }).value;
		} catch (e) { highlighted = escapeHtml(code); }
	} else if (code.length < 5000) {
		try {
			const auto = hljs.highlightAuto(code);
			highlighted = auto.value;
			if (auto.language && !lang) lang = auto.language;
		} catch (e) { highlighted = escapeHtml(code); }
	} else {
		highlighted = escapeHtml(code);
	}
	const label = lang ? escapeHtml(lang) : "";
	const lines = splitHighlightedLines(highlighted);
	// hljs keeps a trailing newline; drop the empty last line it creates.
	if (lines.length > 1 && lines[lines.length - 1].trim() === "") lines.pop();
	const collapsed = lines.length > COLLAPSE_LINES;
	const rows = lines.map((line, i) =>
		'<div class="pans-code-line' + (i >= COLLAPSE_LINES ? ' pans-code-line-extra' : '') + '">' +
			'<button type="button" class="pans-line-num" title="点击高亮/取消该行">' + (i + 1) + "</button>" +
			'<span class="pans-code-line-text">' + (line || " ") + "</span>" +
		"</div>"
	).join("");
	return '<div class="pans-code-block' + (collapsed ? " is-collapsed" : "") + '">' +
		'<div class="pans-code-head">' +
			'<span class="pans-code-lang">' + label + (collapsed ? " · " + lines.length + " 行" : "") + "</span>" +
			'<span class="pans-code-tools">' +
				(collapsed ? '<button class="pans-code-toggle" type="button">展开全部</button>' : "") +
				'<button class="pans-code-copy" type="button">复制</button>' +
			"</span>" +
		"</div>" +
		'<div class="pans-code-body"><pre><code class="hljs">' + rows + "</code></pre></div></div>";
}

function renderKatex(tex, displayMode) {
	try {
		return katex.renderToString(tex, { displayMode: displayMode, throwOnError: false, output: "html" });
	} catch (e) {
		return displayMode ? "$$" + escapeHtml(tex) + "$$" : "$" + escapeHtml(tex) + "$";
	}
}

const markedInstance = new Marked({ breaks: true, gfm: true });

const katexBlockExtension = {
	name: "katexBlock",
	level: "block",
	start: function (src) { return src.search(/\$\$[\s\S]/); },
	tokenizer: function (src) {
		const match = src.match(/^\$\$([\s\S]+?)\$\$(?:\n|$)/);
		if (!match || match[1].length > 10000) return undefined;
		return { type: "katexBlock", raw: match[0], text: match[1].trim() };
	},
	renderer: function (token) {
		return token.type === "katexBlock" ? renderKatex(token.text, true) : undefined;
	},
};

const katexInlineExtension = {
	name: "katexInline",
	level: "inline",
	start: function (src) { return src.search(/\$[\dA-Za-z\\]/); },
	tokenizer: function (src) {
		const match = src.match(/^\$((?:\\.|[^$\\])+?)\$/);
		if (!match || match[1].length > 10000) return undefined;
		return { type: "katexInline", raw: match[0], text: match[1].trim() };
	},
	renderer: function (token) {
		return token.type === "katexInline" ? renderKatex(token.text, false) : undefined;
	},
};

markedInstance.use(katexBlockExtension, katexInlineExtension);

markedInstance.use({
	renderer: {
		code: function (opts) {
			const lang = (opts.lang || "").split(/[\s, {[;\-]/)[0].toLowerCase();
			return renderCodeBlock(opts.text, lang);
		},
		codespan: function (opts) {
			return "<code>" + escapeHtml(opts.text) + "</code>";
		},
	},
});

// Render markdown to sanitized HTML. DOMPurify guards against malicious HTML in
// model output (XSS). It needs a DOM; during SSR there is no window and no real
// chat content renders, so we fall back to raw there (client-side always sanitizes).
export function renderChatMarkdown(md) {
	if (!md) return "";
	let html;
	try {
		html = markedInstance.parse(md);
	} catch (e) {
		console.error("markdown render error:", e);
		return "<pre>" + escapeHtml(md) + "</pre>";
	}
	if (typeof window !== "undefined" && DOMPurify && typeof DOMPurify.sanitize === "function") {
		return DOMPurify.sanitize(html);
	}
	return html;
}
