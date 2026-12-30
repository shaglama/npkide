import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { linkedPlace } from "./InvertedChatDock.js";
import { Markdown, type MarkdownProps } from "./Markdown.js";

const draw = (text: string, more: Omit<MarkdownProps, "text"> = {}) =>
  renderToStaticMarkup(<Markdown text={text} {...more} />)
    .replace(/^<div class="npk-md">/, "")
    .replace(/<\/div>$/, "");

describe("Markdown", () => {
  it("draws what the reference is written in", () => {
    expect(draw("# Moves\n\nA *move* takes `x`\nand **ends** ~~it~~.")).toBe(
      '<h3>Moves</h3><p>A <em>move</em> takes <code class="npk-code-inline">x</code>\n' +
        "and <strong>ends</strong> <del>it</del>.</p>",
    );
    expect(draw("```nitpick\npass a &amp; b;\n```")).toBe(
      '<pre class="npk-pre"><code>pass a &amp;amp; b;</code></pre>',
    );
    expect(draw("3. three\n4. four\n   - nested")).toBe(
      '<ol start="3"><li>three</li><li>four<ul><li>nested</li></ul></li></ol>',
    );
    expect(draw("> quoted\n\n---")).toBe("<blockquote><p>quoted</p></blockquote><hr/>");
    const table = draw("| Sign | Means |\n|---|---|\n| `a \\| b` | either |");
    expect(table).toContain('<th scope="col">Sign</th>');
    expect(table).toContain('<td><code class="npk-code-inline">a | b</code></td><td>either</td>');
  });

  it("keeps the paragraphs of a list item apart", () => {
    expect(draw("- one\n\n  more\n- two")).toBe(
      "<ul><li><p>one</p><p>more</p></li><li><p>two</p></li></ul>",
    );
  });

  it("shows each line end of a message, and all that is in it", () => {
    const text = "a\nb <!-- c --> d\n\n<!-- e --> f";
    expect(draw(text)).toBe('<p>a\nb  d</p><p class="npk-md-plain">f</p>');
    expect(draw(text, { message: true })).toBe(
      '<p>a<br/>\nb &lt;!-- c --&gt; d</p><p class="npk-md-plain">&lt;!-- e --&gt; f</p>',
    );
  });

  it("leaves out a heading that the page shows by itself", () => {
    expect(draw("## 5. `pick`\n\nArms.", { heading: "5. `pick`" })).toBe("<p>Arms.</p>");
    expect(draw("## Other\n\nArms.", { heading: "5. `pick`" })).toContain("Other");
    expect(renderToStaticMarkup(<Markdown inline text="5. `pick`" />)).toBe(
      '5. <code class="npk-code-inline">pick</code>',
    );
  });

  it("takes everything that looks like HTML for text", () => {
    expect(draw("A List<int32> of <b>x</b> &lt;y&gt; &#8594; &mystery;")).toBe(
      "<p>A List&lt;int32&gt; of &lt;b&gt;x&lt;/b&gt; &lt;y&gt; → &amp;mystery;</p>",
    );
    expect(draw("<div>\n  <script>alert(1)</script>\n</div>\n\n<!-- a note -->\n\nafter")).toBe(
      '<p class="npk-md-plain">&lt;div&gt;\n  &lt;script&gt;alert(1)&lt;/script&gt;\n&lt;/div&gt;</p><p>after</p>',
    );
  });

  it("links to the web and to other documents, and to nothing else", () => {
    const web = "https://example.invalid/a?b=1&amp;c=2";
    expect(draw("[docs](https://example.invalid/a?b=1&c=2)")).toBe(
      `<p><a href="${web}" title="${web}" target="_blank" rel="noreferrer">docs</a></p>`,
    );
    expect(draw("it returns uint8[](x)")).toBe("<p>it returns uint8[](x)</p>");
    const page = "[errors page](05_ERRORS.md#relay)";
    expect(draw(page)).toBe("<p>errors page</p>");
    expect(draw(page, { onFollow: () => undefined })).toContain("<button");
    for (const link of [
      "javascript:alert(1)",
      "JavaScript:alert(1)",
      "data:text/html,x",
      "file:///etc/passwd",
      "&#x09;javascript:alert(1)",
      "&#x01;file:///etc/passwd",
    ]) {
      expect(draw(`[here](${link})`, { onFollow: () => undefined })).toBe("<p>here</p>");
    }
    expect(draw("[main.npk:12](main.npk:12)", { onFollow: () => undefined })).toContain("<button");
    expect(draw("Use &toString; and &constructor; and `&__proto__;`")).toBe(
      '<p>Use &amp;toString; and &amp;constructor; and <code class="npk-code-inline">&amp;__proto__;</code></p>',
    );
    expect(draw("0. zero\n1. one")).toBe('<ol start="0"><li>zero</li><li>one</li></ol>');
    const badge = draw("[![badge](https://example.invalid/b.png)](https://example.invalid)");
    expect(badge).toBe(
      '<p><a href="https://example.invalid" title="https://example.invalid" target="_blank" rel="noreferrer">badge</a></p>',
    );
  });

  it("never loads a picture", () => {
    const html = draw("![a chart](https://example.invalid/x.png)");
    expect(html).not.toContain("<img");
    expect(html).toContain(">a chart</a>");
  });

  // Each of these keeps the parser busy for more than half a minute, or
  // exhausts its stack.
  it("shows a text that is nothing but marks as it is", () => {
    for (const unit of ["*a ", "_a_", "`a", "![a]("]) {
      const text = unit.repeat(40_000 / unit.length).trimEnd();
      expect(draw(text)).toBe(`<p>${text}</p>`);
    }
    for (const unit of [">", "1. ", "+ "]) {
      expect(draw(unit.repeat(20_000))).toContain(unit.repeat(1_000).trim().replaceAll(">", "&gt;"));
    }
    expect(draw("word ".repeat(50_000))).toContain('<p class="npk-md-plain">word word');
  });
});

describe("Links in a message", () => {
  it("name a file of the project and a line in it", () => {
    for (const [link, relPath, line] of [
      ["src/a.npk", "src/a.npk", 1],
      ["./src/a.npk:12", "src/a.npk", 12],
      ["src/a.npk:12:5", "src/a.npk", 12],
      ["src/a.npk#L40", "src/a.npk", 40],
      ["src/a.npk#L40-L52", "src/a.npk", 40],
      ["docs/my%20notes.md#top", "docs/my notes.md", 1],
      ["100%.npk", "100%.npk", 1],
    ] as const) {
      expect(linkedPlace(link), link).toEqual({ relPath, line });
    }
  });
});
