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

function escapeHtml(s) {
	return s.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;")
		.replaceAll('"', "&quot;").replaceAll("'", "&#039;");
}

// Code block: language label + copy button + line numbers.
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
	// Split highlighted code into lines for line numbers
	const lines = highlighted.split("\n");
	const lineNums = lines.map((_, i) => `<span class="pans-line-num">${i + 1}</span>`).join("");
	return '<div class="pans-code-block">' +
		'<div class="pans-code-head">' +
			'<span class="pans-code-lang">' + label + "</span>" +
			'<button class="pans-code-copy" type="button">复制</button>' +
		"</div>" +
		'<div class="pans-code-body">' +
			'<div class="pans-line-nums">' + lineNums + "</div>" +
			"<pre><code class=\"hljs\">" + highlighted + "</code></pre>" +
		"</div></div>";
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