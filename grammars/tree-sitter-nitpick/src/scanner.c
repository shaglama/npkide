#include <tree_sitter/parser.h>
#include <stdbool.h>

enum TokenType {
  TEMPLATE_CHARS,
  BLOCK_COMMENT,
  ERROR_SENTINEL,
};

void *tree_sitter_nitpick_external_scanner_create(void) { return NULL; }
void tree_sitter_nitpick_external_scanner_destroy(void *payload) { (void)payload; }
unsigned tree_sitter_nitpick_external_scanner_serialize(void *payload, char *buffer) {
  (void)payload; (void)buffer; return 0;
}
void tree_sitter_nitpick_external_scanner_deserialize(void *payload, const char *buffer, unsigned length) {
  (void)payload; (void)buffer; (void)length;
}

bool tree_sitter_nitpick_external_scanner_scan(void *payload, TSLexer *lexer, const bool *valid_symbols) {
  (void)payload;

  // During error recovery Tree-sitter sets all valid_symbols to true, including
  // ERROR_SENTINEL. Bail out so TEMPLATE_CHARS never swallows the rest of the file.
  if (valid_symbols[ERROR_SENTINEL]) {
    return false;
  }

  if (valid_symbols[TEMPLATE_CHARS]) {
    bool has_content = false;
    while (lexer->lookahead != 0) {
      if (lexer->lookahead == '`') {
        break;
      }
      if (lexer->lookahead == '&') {
        lexer->mark_end(lexer);
        lexer->advance(lexer, false);
        if (lexer->lookahead == '{') {
          break;
        }
        has_content = true;
        continue;
      }
      if (lexer->lookahead == '\\') {
        lexer->advance(lexer, false);
        if (lexer->lookahead != 0) {
          lexer->advance(lexer, false);
        }
        has_content = true;
        continue;
      }
      lexer->advance(lexer, false);
      has_content = true;
    }
    if (has_content) {
      lexer->mark_end(lexer);
      lexer->result_symbol = TEMPLATE_CHARS;
      return true;
    }
  }

  if (valid_symbols[BLOCK_COMMENT] && lexer->lookahead == '/') {
    lexer->advance(lexer, false);
    if (lexer->lookahead != '*') {
      return false;
    }
    lexer->advance(lexer, false);
    bool prev_star = false;
    while (lexer->lookahead != 0) {
      if (prev_star && lexer->lookahead == '/') {
        lexer->advance(lexer, false);
        lexer->mark_end(lexer);
        lexer->result_symbol = BLOCK_COMMENT;
        return true;
      }
      prev_star = (lexer->lookahead == '*');
      lexer->advance(lexer, false);
    }
  }

  return false;
}
