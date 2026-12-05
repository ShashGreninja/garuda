// A fake DOM just big enough for the extension's scripts, and a loader that runs them in one `node:vm` context
// the way the browser runs plain <script> files: top-level declarations are shared between them.
// ponytail: hand-rolled DOM, no HTML parser on purpose (the code under test must never need one); swap in jsdom
// only if a test needs real layout or events.
const fs = require("node:fs");
const path = require("node:path");
const vm = require("node:vm");

class Node {
    constructor() { this.childNodes = []; this.parentNode = null; }
    get firstChild() { return this.childNodes[0] || null; }
    get children() { return this.childNodes.filter((c) => c instanceof Element); }
    get childElementCount() { return this.children.length; }
    get textContent() { return this.childNodes.map((c) => c.textContent).join(""); }
    set textContent(v) { this.replaceChildren(new Text(String(v))); }
    append(...ns) {
        for (const n of ns) {
            const c = typeof n === "string" ? new Text(n) : n;
            c.parentNode = this;
            this.childNodes.push(c);
        }
    }
    prepend(...ns) { const rest = this.childNodes; this.childNodes = []; this.append(...ns); this.childNodes.push(...rest); }
    replaceChildren(...ns) { this.childNodes = []; this.append(...ns); }
    remove() { if (this.parentNode) this.parentNode.childNodes = this.parentNode.childNodes.filter((c) => c !== this); }
    contains(n) { return n === this || this.childNodes.some((c) => c.contains(n)); }
    /** Every element under this one, depth first. */
    all() { return this.children.flatMap((c) => [c, ...c.all()]); }
}

class Text extends Node {
    constructor(t) { super(); this.data = t; }
    get textContent() { return this.data; }
}

class Element extends Node {
    constructor(tag) {
        super();
        this.tagName = tag.toUpperCase();
        this.className = "";
        this.attrs = {};
        this.dataset = {};
        this.style = {};
        this.listeners = {};
        const el = this;
        this.classList = {
            add: (c) => { if (!el.classList.contains(c)) el.className = (el.className + " " + c).trim(); },
            remove: (c) => { el.className = el.className.split(" ").filter((x) => x !== c).join(" "); },
            contains: (c) => el.className.split(" ").includes(c),
        };
    }
    setAttribute(k, v) { this.attrs[k] = String(v); }
    getAttribute(k) { return k in this.attrs ? this.attrs[k] : null; }
    addEventListener(t, fn) { (this.listeners[t] ||= []).push(fn); }
    removeEventListener() { }
    focus() { }
    select() { }
    querySelector() { return null; }
    querySelectorAll() { return []; }
    getBoundingClientRect() { return { right: 0, bottom: 0 }; }
}

function makeDocument() {
    const ids = new Map();
    const doc = {
        documentElement: new Element("html"),
        body: new Element("body"),
        activeElement: null,
        createElement: (t) => new Element(t),
        createElementNS: (_ns, t) => new Element(t),
        createTextNode: (t) => new Text(String(t)),
        getElementById: (id) => { if (!ids.has(id)) ids.set(id, new Element("div")); return ids.get(id); },
        importNode: (n) => n,
        addEventListener() { },
        removeEventListener() { },
    };
    return doc;
}

const EXT = path.join(__dirname, "..");

/** Run extension scripts in a fresh context. `globals` adds stubs (`chrome`, `state`, ...). */
function load(files, globals = {}) {
    const document = makeDocument();
    const ctx = vm.createContext({
        console, document, Node, Element, Text, URL, BigInt, Date, Math, JSON, Promise,
        navigator: { clipboard: { writeText: async () => { } } },
        setTimeout: () => 0, clearTimeout: () => { }, setInterval: () => 0, clearInterval: () => { },
        localStorage: { getItem: () => null },
        ...globals,
    });
    for (const f of files) vm.runInContext(fs.readFileSync(path.join(EXT, f), "utf8"), ctx, { filename: f });
    /** Read any top-level name, including `const` and `let` ones. */
    ctx.get = (expr) => vm.runInContext(expr, ctx);
    return ctx;
}

/** The element under `root` whose text is exactly `text` and whose tag is `tag`. */
function find(root, tag, text) {
    return root.all().find((e) => e.tagName === tag.toUpperCase() && e.textContent === text);
}

module.exports = { load, find, EXT, makeDocument };
