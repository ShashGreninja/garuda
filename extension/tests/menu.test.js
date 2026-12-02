// tier: unit
const test = require("node:test");
const assert = require("node:assert/strict");
const { load, find, makeDocument } = require("./dom.js");

test("zkAPI controls have their own tab", async () => {
    const document = makeDocument();
    let fundingOptions;
    const c = load(["common.js", "menu.js"], {
        document,
        extensionPrefs: {}, state: {}, link: null,
        $: (id) => document.getElementById(id),
        icon: () => document.createElement("span"),
        settingsControls: () => c.document.createElement("div"),
        setupSelect: (label, values, current) => {
            if (label === "Funding operation") fundingOptions = values;
            const wrap = c.document.createElement("label");
            wrap.textContent = label;
            const select = c.document.createElement("select");
            select.value = current;
            wrap.append(select);
            return {wrap, select};
        },
    });
    assert.ok(find(c.document.getElementById("tabs"), "button", "zkAPI"));
    await c.get("openPage")("zkAPI", null);
    assert.ok(c.document.getElementById("menuBody").textContent.includes("Funding operation"));
    assert.ok(fundingOptions.some(([value]) => value === "resume_withdrawal"));
    assert.ok(find(c.document.getElementById("menuBody"), "button", "Open recovery menu in terminal"));
});
