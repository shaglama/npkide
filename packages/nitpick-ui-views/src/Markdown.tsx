import { Lexer, type MarkedToken, type Token, type TokensList } from "marked";
import { type ReactNode, memo, useMemo } from "react";

export interface MarkdownProps {
  readonly text: string;
  /** Reads the text as a message and not as a document: each line end counts,
   *  and comments show, so that nothing in it goes unseen. */
  readonly message?: boolean;
  /** Reads only the marks within a line, as in a title. */
  readonly inline?: boolean;
  /** A heading the page already shows above the text, which then goes without. */
  readonly heading?: string;
  /** Follows a link that leads to another document and not to the web.
   *  Without it such a link is plain text. */
  readonly onFollow?: (href: string) => void;
}

/** Signs that may begin or end a mark in one run of text. The parser's time
 *  grows with their square or worse: 10,000 can take it a minute. */
const MAX_SIGNS = 1_000;

/** How deep lists, quotes and marks may stand inside one another. */
const MAX_DEPTH = 20;

/** Characters of a text that is still read for its marks. */
const MAX_TEXT = 200_000;

const NAMED: Readonly<Record<string, string>> = {
  amp: "&",
  lt: "<",
  gt: ">",
  quot: '"',
  apos: "'",
  nbsp: "\u00a0",
};

/** The characters that entities stand for. The parser writes some itself,
 *  because it prepares its text for HTML. */
function plain(text: string): string {
  return text.replace(/&(?:#(\d{1,7})|#x([\da-f]{1,6})|(\w+));/gi, (all, dec, hex, name) => {
    const code = dec ? Number(dec) : hex ? Number.parseInt(hex, 16) : null;
    if (code === null) return Object.hasOwn(NAMED, name) ? NAMED[name]! : all;
    return code <= 0x10ffff ? String.fromCodePoint(code) : all;
  });
}

/** The parser, for texts that anyone may have written: what would take it long
 *  is left as plain text. */
class Reader extends Lexer {
  #depth = 0;

  override blockTokens(src: string, tokens?: Token[], clipped?: boolean): Token[];
  override blockTokens(src: string, tokens?: TokensList, clipped?: boolean): TokensList;
  override blockTokens(src: string, tokens: Token[] = [], clipped?: boolean): Token[] {
    if (this.#depth >= MAX_DEPTH) return asIs(src, tokens);
    this.#depth += 1;
    try {
      return super.blockTokens(src, tokens, clipped);
    } finally {
      this.#depth -= 1;
    }
  }

  override inlineTokens(src: string, tokens: Token[] = []): Token[] {
    const signs = src.match(/[*_`~[\]<>!\\]/g)?.length ?? 0;
    return signs > MAX_SIGNS ? asIs(src, tokens) : super.inlineTokens(src, tokens);
  }
}

function asIs(src: string, tokens: Token[]): Token[] {
  tokens.push({ type: "text", raw: src, text: src });
  return tokens;
}

function read(text: string, message: boolean, inline: boolean): readonly Token[] {
  if (text.length > MAX_TEXT) return asIs(text, []);
  const reader = new Reader({ gfm: true, breaks: message });
  return inline ? reader.inlineTokens(text) : reader.lex(text);
}

/** What holds for a whole text. */
interface Page {
  readonly message: boolean;
  readonly onFollow: MarkdownProps["onFollow"];
  readonly inLink?: boolean;
}

function all(tokens: readonly Token[] | undefined, page: Page, depth: number): ReactNode[] {
  return (tokens ?? []).map((token, at) => (
    <Part key={at} token={token as MarkedToken} page={page} depth={depth + 1} />
  ));
}

function Link({
  href,
  onFollow,
  children,
}: {
  href: string;
  onFollow: MarkdownProps["onFollow"];
  children: ReactNode;
}) {
  const target = plain(href).replace(/^[\s\u0000-\u001f]+|[\s\u0000-\u001f]+$/g, "");
  if (/^https?:\/\//i.test(target)) {
    return (
      <a href={target} title={target} target="_blank" rel="noreferrer">
        {children}
      </a>
    );
  }
  // Any other scheme, such as `javascript:`, is not a link, while a top-level
  // `file.ext:line(:col)` reference is allowed.
  const isScheme =
    /^[a-z][a-z\d+.-]*:/i.test(target) &&
    !/^[^/\\:]+\.[a-z\d]+:\d+(?:[:-]\d+)*$/i.test(target);
  if (!onFollow || !target || isScheme) return <>{children}</>;
  return (
    <button type="button" className="npk-link-btn" title={target} onClick={() => onFollow(target)}>
      {children}
    </button>
  );
}

function Part({ token, page, depth }: { token: MarkedToken; page: Page; depth: number }) {
  if (depth > MAX_DEPTH) return <>{token.raw}</>;
  const inner = (tokens: readonly Token[] | undefined) => all(tokens, page, depth);
  switch (token.type) {
    case "space":
    case "def":
      return null;
    case "heading": {
      const Heading = `h${Math.min(6, token.depth + 2)}` as "h3" | "h4" | "h5" | "h6";
      return <Heading>{inner(token.tokens)}</Heading>;
    }
    case "paragraph":
      return <p>{inner(token.tokens)}</p>;
    case "code":
      return (
        <pre className="npk-pre">
          <code>{token.text}</code>
        </pre>
      );
    case "blockquote":
      return <blockquote>{inner(token.tokens)}</blockquote>;
    case "list": {
      const items = token.items.map((item, at) => (
        <li key={at}>
          {item.task ? <input type="checkbox" checked={item.checked === true} disabled readOnly /> : null}
          {/* With blank lines between them, the texts of an item are paragraphs. */}
          {inner(
            item.loose
              ? item.tokens.map((t) => (t.type === "text" ? { ...t, type: "paragraph" } : t))
              : item.tokens,
          )}
        </li>
      ));
      return token.ordered ? (
        <ol start={typeof token.start === "number" ? token.start : 1}>{items}</ol>
      ) : (
        <ul>{items}</ul>
      );
    }
    case "table":
      return (
        <div className="npk-md-table">
          <table className="npk-table">
            <thead>
              <tr>
                {token.header.map((cell, at) => (
                  <th key={at} scope="col">
                    {inner(cell.tokens)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {token.rows.map((row, line) => (
                <tr key={line}>
                  {row.map((cell, at) => (
                    <td key={at}>{inner(cell.tokens)}</td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      );
    case "hr":
      return <hr />;
    case "br":
      return (
        <>
          <br />
          {"\n"}
        </>
      );
    case "strong":
      return <strong>{inner(token.tokens)}</strong>;
    case "em":
      return <em>{inner(token.tokens)}</em>;
    case "del":
      return <del>{inner(token.tokens)}</del>;
    case "codespan":
      return <code className="npk-code-inline">{plain(token.text)}</code>;
    case "link":
      // Without a text there would be nothing to see of it.
      if (!token.text.trim()) return <>{token.raw}</>;
      return (
        <Link href={token.href} onFollow={page.onFollow}>
          {all(token.tokens, { ...page, inLink: true }, depth)}
        </Link>
      );
    case "image": {
      // Never loaded: a picture in a message would tell its server that it
      // was read, and carry whatever its address holds.
      const label = plain(token.text) || plain(token.href);
      if (page.inLink) return <>{label}</>;
      return (
        <Link href={token.href} onFollow={undefined}>
          {label}
        </Link>
      );
    }
    case "html": {
      // `List<int32>` outside of code counts as HTML, so it shows as it is.
      if (/^<br\s*\/?>$/i.test(token.raw.trim())) return <br />;
      const shown = page.message ? token.raw : token.raw.replace(/<!--[\s\S]*?(?:-->|$)/g, "");
      if (!token.block) return <>{shown}</>;
      return shown.trim() ? <p className="npk-md-plain">{shown.trim()}</p> : null;
    }
    case "text":
      if ("tokens" in token && token.tokens) return <>{inner(token.tokens)}</>;
      // On its own at the top it is a text too long to be read.
      return depth > 1 ? <>{plain(token.text)}</> : <p className="npk-md-plain">{token.text}</p>;
    case "escape":
      return <>{plain(token.text)}</>;
    default:
      return <>{token.raw}</>;
  }
}

/** A text written in Markdown. It becomes elements of the page one by one and
 *  never passes through HTML, so nothing in it can act on the page. */
export const Markdown = memo(function Markdown({
  text,
  message = false,
  inline = false,
  heading,
  onFollow,
}: MarkdownProps) {
  const tokens = useMemo(() => read(text, message, inline), [text, message, inline]);
  const page = { message, onFollow };
  if (inline) return <>{all(tokens, page, 1)}</>;
  const first = tokens[0];
  const repeated =
    heading !== undefined && first?.type === "heading" && first["text"].trim() === heading.trim();
  return <div className="npk-md">{all(repeated ? tokens.slice(1) : tokens, page, 0)}</div>;
});
