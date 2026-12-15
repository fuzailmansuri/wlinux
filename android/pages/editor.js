// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Shreya Deshannavar
// The text of the code editor (EditorScreen.kt), which has the tabs and buttons.
// It calls `editor`; `Host.changed(id, text)` tells it what the user has typed.
import { indentLess, indentWithTab, redo, undo } from "@codemirror/commands";
import { cpp } from "@codemirror/lang-cpp";
import { css } from "@codemirror/lang-css";
import { go } from "@codemirror/lang-go";
import { html } from "@codemirror/lang-html";
import { java } from "@codemirror/lang-java";
import { javascript } from "@codemirror/lang-javascript";
import { json } from "@codemirror/lang-json";
import { markdown } from "@codemirror/lang-markdown";
import { php } from "@codemirror/lang-php";
import { python } from "@codemirror/lang-python";
import { rust } from "@codemirror/lang-rust";
import { sql } from "@codemirror/lang-sql";
import { xml } from "@codemirror/lang-xml";
import { yaml } from "@codemirror/lang-yaml";
import { indentUnit, StreamLanguage } from "@codemirror/language";
import { dockerFile } from "@codemirror/legacy-modes/mode/dockerfile";
import { lua } from "@codemirror/legacy-modes/mode/lua";
import { properties } from "@codemirror/legacy-modes/mode/properties";
import { ruby } from "@codemirror/legacy-modes/mode/ruby";
import { shell } from "@codemirror/legacy-modes/mode/shell";
import { toml } from "@codemirror/legacy-modes/mode/toml";
import { EditorState } from "@codemirror/state";
import { oneDark } from "@codemirror/theme-one-dark";
import { keymap } from "@codemirror/view";
import { basicSetup, EditorView } from "codemirror";

const old = (mode) => () => StreamLanguage.define(mode);
const ts = () => javascript({ typescript: true, jsx: true });
/** Colours by the file's ending: the language, and how far it indents. */
const languages = {
  py: [python, 4], js: [javascript, 2], mjs: [javascript, 2], jsx: [ts, 2], ts: [ts, 2], tsx: [ts, 2],
  html: [html, 2], htm: [html, 2], css: [css, 2], json: [json, 2], md: [markdown, 2],
  c: [cpp, 4], h: [cpp, 4], cc: [cpp, 4], cpp: [cpp, 4], hpp: [cpp, 4], java: [java, 4], php: [php, 4],
  rs: [rust, 4], go: [go, 0], sql: [sql, 2], xml: [xml, 2], svg: [xml, 2], yml: [yaml, 2], yaml: [yaml, 2],
  sh: [old(shell), 2], bash: [old(shell), 2], rb: [old(ruby), 2], lua: [old(lua), 2], toml: [old(toml), 2],
  ini: [old(properties), 2], conf: [old(properties), 2], dockerfile: [old(dockerFile), 2], makefile: [null, 0],
};

const light = location.hash === "#light";
document.documentElement.classList.toggle("light", light);

const theme = EditorView.theme({
  "&": { height: "100%", fontSize: "14px" },
  "&, .cm-gutters": { backgroundColor: "var(--background)" },
  ".cm-scroller": { fontFamily: "monospace" },
}, { dark: !light });

/** The open files: id → the state of those that are not shown. */
const files = new Map();
let shown = null;
let timer = 0;

const view = new EditorView({ parent: document.getElementById("text") });

/** Tells the app what was typed, now. */
function flush() {
  if (!timer) return;
  clearTimeout(timer);
  timer = 0;
  Host.changed(shown, view.state.sliceDoc());
}

function state(name, text) {
  const [language, indent] = languages[name.toLowerCase().split(".").pop()] ?? [null, 2];
  return EditorState.create({
    doc: text,
    extensions: [
      basicSetup,
      keymap.of([indentWithTab]),
      indentUnit.of(indent ? " ".repeat(indent) : "\t"),
      // As in the file, so that saving changes only what was typed.
      EditorState.lineSeparator.of(/(^|[^\r])\n/.test(text) || !text.includes("\n") ? "\n" : "\r\n"),
      language ? language() : [],
      theme, // before oneDark, whose colours it replaces
      light ? [] : oneDark,
      EditorView.lineWrapping,
      EditorView.updateListener.of((update) => {
        if (!update.docChanged) return;
        clearTimeout(timer);
        timer = setTimeout(flush, 300);
      }),
    ],
  });
}

window.editor = {
  open(id, name, text) { files.set(id, state(name, text)); },
  show(id) {
    if (id === shown) return;
    flush();
    if (files.has(shown)) files.set(shown, view.state);
    shown = id;
    view.setState(files.get(id));
  },
  close(id) {
    flush();
    files.delete(id);
  },
  flush,
};

const key = (label, action, name = label) => {
  const button = document.createElement("button");
  button.textContent = label;
  button.ariaLabel = name;
  // The text keeps the focus, and so the phone's keyboard stays.
  button.addEventListener("pointerdown", (event) => event.preventDefault());
  button.addEventListener("mousedown", (event) => event.preventDefault());
  button.addEventListener("click", () => {
    if (typeof action === "string") view.dispatch(view.state.replaceSelection(action), { scrollIntoView: true, userEvent: "input.type" });
    else action(view);
  });
  document.getElementById("keys").append(button);
};
key("↶", undo, "Undo");
key("↷", redo, "Redo");
key("⇥", indentWithTab.run, "Indent");
key("⇤", indentLess, "Indent less");
for (const symbol of "{}()[]<>=\"':;#/\\|&$_-+*!") key(symbol, symbol);

Host.ready();
