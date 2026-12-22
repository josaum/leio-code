#include "tree_sitter/alloc.h"
#include "tree_sitter/parser.h"

#include <string.h>

// Sounio drops newlines in its lexer, but its parser still compares the line of
// a token with the line of the one before it (`had_newline_before` in
// self-hosted/parser/parser.sio). That comparison decides whether `(`, `[`, `*`
// and `&` continue an expression, and whether an operator after a block does.
// This scanner reproduces it. It also reads block comments, which nest.
//
// A block comment is a token of its own, so the scan for the token after it no
// longer sees a newline that came before or inside the comment. When that
// newline changes the reading, the comment's scan says so in the state, and the
// very next scan turns it into an empty token that ends the statement. Nothing
// else is kept between tokens.

// Order must match `externals` in grammar.js.
enum TokenType {
    BLOCK_COMMENT,
    CALL_OPEN,
    INDEX_OPEN,
    INFIX_STAR,
    INFIX_AMP,
    INFIX_AUDIT,
    BLOCK_BREAK,
    LINE_BREAK,
    BODY_OPEN,
    ERROR_SENTINEL,
};

typedef struct {
    // BLOCK_BREAK or LINE_BREAK when the token after a block comment owes one,
    // otherwise 0 (which is BLOCK_COMMENT, never owed).
    uint8_t pending;
    // Where the scan that pays it starts: the next block comment or that token.
    uint32_t column;
} Scanner;

// How many comments to read past in search of the next token. A longer run ends
// the statement, so that no input makes every comment re-read the rest of them.
#define MAX_COMMENTS 32

void *tree_sitter_sounio_external_scanner_create(void) { return ts_calloc(1, sizeof(Scanner)); }

void tree_sitter_sounio_external_scanner_destroy(void *payload) { ts_free(payload); }

unsigned tree_sitter_sounio_external_scanner_serialize(void *payload, char *buffer) {
    const Scanner *scanner = (const Scanner *)payload;
    if (scanner->pending == 0) {
        return 0;
    }
    buffer[0] = (char)scanner->pending;
    memcpy(buffer + 1, &scanner->column, sizeof scanner->column);
    return 1 + sizeof scanner->column;
}

void tree_sitter_sounio_external_scanner_deserialize(void *payload, const char *buffer, unsigned length) {
    Scanner *scanner = (Scanner *)payload;
    scanner->pending = 0;
    scanner->column = 0;
    if (length == 1 + sizeof scanner->column) {
        scanner->pending = (uint8_t)buffer[0];
        memcpy(&scanner->column, buffer + 1, sizeof scanner->column);
    }
}

static inline void advance(TSLexer *lexer) { lexer->advance(lexer, false); }

static inline void skip(TSLexer *lexer) { lexer->advance(lexer, true); }

static inline bool is_blank(int32_t c) { return c == ' ' || c == '\t' || c == '\r'; }

static inline bool is_space(int32_t c) { return is_blank(c) || c == '\n'; }

// ε, ∂, ∇ and ∞ are the only letters outside ASCII.
static inline bool is_word(int32_t c) {
    return (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' ||
           c == 0x03B5 || c == 0x2202 || c == 0x2207 || c == 0x221E;
}

// Consumes `word` if the input continues with exactly that word.
static bool consume_word(TSLexer *lexer, const char *word) {
    for (; *word; word++) {
        if (lexer->lookahead != *word) {
            return false;
        }
        advance(lexer);
    }
    return !is_word(lexer->lookahead);
}

// `x audit Name`: the word, then a name on the same line. `audit` is an
// ordinary name anywhere else. Leaves the lexer past the word and the blanks.
static bool consume_infix_audit(TSLexer *lexer, bool mark) {
    if (!consume_word(lexer, "audit")) {
        return false;
    }
    if (mark) {
        lexer->mark_end(lexer);
    }
    while (lexer->lookahead == ' ' || lexer->lookahead == '\t') {
        advance(lexer);
    }
    return is_word(lexer->lookahead);
}

// Called just past the opening `/*`. False if the comment never closes.
static bool consume_block_comment(TSLexer *lexer, bool *newline) {
    unsigned depth = 1;
    while (!lexer->eof(lexer)) {
        *newline |= lexer->lookahead == '\n';
        if (lexer->lookahead == '*') {
            advance(lexer);
            if (lexer->lookahead == '/') {
                advance(lexer);
                if (--depth == 0) {
                    return true;
                }
            }
        } else if (lexer->lookahead == '/') {
            advance(lexer);
            if (lexer->lookahead == '*') {
                advance(lexer);
                depth++;
            }
        } else {
            advance(lexer);
        }
    }
    return false;
}

// Called just past an operator. True if its operand follows with nothing in
// between: a comment separates them as much as a space does.
static bool is_tight(TSLexer *lexer) {
    if (is_space(lexer->lookahead) || lexer->eof(lexer)) {
        return false;
    }
    if (lexer->lookahead != '/') {
        return true;
    }
    advance(lexer);
    return lexer->lookahead != '/' && lexer->lookahead != '*';
}

// `.` continues across lines even after a block, and `else` belongs to it.
static bool continues_block(TSLexer *lexer) {
    return lexer->eof(lexer) || lexer->lookahead == '.' || (lexer->lookahead == 'e' && consume_word(lexer, "else"));
}

// Decides whether a block-like expression ends its statement here. The token is
// empty and sits before the whitespace, so everything consumed is lookahead.
// `newline` says whether a line end was already crossed.
static bool scan_block_break(TSLexer *lexer, bool newline) {
    for (unsigned comments = 0;; comments++) {
        while (is_space(lexer->lookahead)) {
            newline |= lexer->lookahead == '\n';
            advance(lexer);
        }
        if (lexer->lookahead != '/' || comments == MAX_COMMENTS) {
            break;
        }
        advance(lexer);
        if (lexer->lookahead == '/') {
            while (lexer->lookahead != '\n' && !lexer->eof(lexer)) {
                advance(lexer);
            }
        } else if (lexer->lookahead == '*') {
            advance(lexer);
            if (!consume_block_comment(lexer, &newline)) {
                return false;
            }
        } else {
            // A division on a new line: an operator like any other.
            lexer->result_symbol = BLOCK_BREAK;
            return newline;
        }
    }
    if (!newline || continues_block(lexer)) {
        return false;
    }
    lexer->result_symbol = BLOCK_BREAK;
    return true;
}

// Called just past a block comment that had a newline before or inside it.
// Finds the token that follows and says which break, if any, that newline
// causes before it. The parse state there is the one here, because only
// comments lie in between, so `valid_symbols` already holds for it.
static uint8_t hidden_break(TSLexer *lexer, const bool *valid_symbols, uint32_t *column) {
    const bool may_break = valid_symbols[BLOCK_BREAK];
    if (!may_break && !valid_symbols[LINE_BREAK]) {
        return 0;
    }
    while (is_blank(lexer->lookahead)) {
        advance(lexer);
    }
    *column = lexer->get_column(lexer);

    for (unsigned comments = 0;; comments++) {
        while (is_blank(lexer->lookahead)) {
            advance(lexer);
        }
        // After a real newline the token needs no help, and a line comment ends
        // with one.
        if (lexer->lookahead == '\n' || lexer->eof(lexer)) {
            return 0;
        }
        if (lexer->lookahead != '/') {
            break;
        }
        advance(lexer);
        if (lexer->lookahead != '*') {
            return lexer->lookahead != '/' && may_break ? BLOCK_BREAK : 0;
        }
        advance(lexer);
        bool ignored = false;
        if (comments == MAX_COMMENTS || !consume_block_comment(lexer, &ignored)) {
            return 0;
        }
    }

    if (may_break) {
        return continues_block(lexer) ? 0 : BLOCK_BREAK;
    }
    switch (lexer->lookahead) {
        case '(':
            return valid_symbols[CALL_OPEN] ? LINE_BREAK : 0;
        case '[':
            return valid_symbols[INDEX_OPEN] ? LINE_BREAK : 0;
        case '*':
            if (!valid_symbols[INFIX_STAR]) {
                return 0;
            }
            advance(lexer);
            return lexer->lookahead != '=' && is_tight(lexer) ? LINE_BREAK : 0;
        case '&':
            if (!valid_symbols[INFIX_AMP]) {
                return 0;
            }
            advance(lexer);
            return lexer->lookahead != '&' && lexer->lookahead != '=' && lexer->lookahead != '!' && is_tight(lexer)
                       ? LINE_BREAK
                       : 0;
        // `x audit Name` holds on one line only, like a call and its `(`.
        case 'a':
            return valid_symbols[INFIX_AUDIT] && consume_infix_audit(lexer, false) ? LINE_BREAK : 0;
        default:
            return 0;
    }
}

static inline bool accept(TSLexer *lexer, enum TokenType token) {
    lexer->mark_end(lexer);
    lexer->result_symbol = token;
    return true;
}

bool tree_sitter_sounio_external_scanner_scan(void *payload, TSLexer *lexer, const bool *valid_symbols) {
    Scanner *scanner = (Scanner *)payload;
    const uint8_t pending = scanner->pending;
    const uint32_t column = scanner->column;
    scanner->pending = 0;
    scanner->column = 0;

    // During error recovery every token is marked valid, and none of the
    // newline-sensitive ones can be trusted.
    const bool recovering = valid_symbols[ERROR_SENTINEL];
    const bool may_break = !recovering && valid_symbols[BLOCK_BREAK];

    // An empty break ends here, before any whitespace.
    lexer->mark_end(lexer);

    bool newline = false;
    while (is_space(lexer->lookahead)) {
        newline |= lexer->lookahead == '\n';
        skip(lexer);
    }
    // The column guards against a state that an abandoned parse left behind.
    const bool owed = pending != 0 && !newline && lexer->get_column(lexer) == column;

    if (lexer->lookahead == '/') {
        advance(lexer);
        if (lexer->lookahead == '*') {
            advance(lexer);
            newline |= owed;
            // The compiler refuses a comment that never closes (E272). Reading
            // it as `/` and `*` would hide that, so report a token no rule takes.
            if (!consume_block_comment(lexer, &newline)) {
                return accept(lexer, ERROR_SENTINEL);
            }
            lexer->mark_end(lexer);
            lexer->result_symbol = BLOCK_COMMENT;
            if (newline && !recovering) {
                scanner->pending = hidden_break(lexer, valid_symbols, &scanner->column);
            }
            return true;
        }
        if (lexer->lookahead == '/' && may_break) {
            while (lexer->lookahead != '\n' && !lexer->eof(lexer)) {
                advance(lexer);
            }
            return scan_block_break(lexer, newline);
        }
        // A division on a new line: the block before it ends like before any
        // other operator. The token is empty, so the `/` is not consumed.
        if (may_break && (newline || owed)) {
            lexer->result_symbol = BLOCK_BREAK;
            return true;
        }
        return false;
    }

    if (recovering) {
        return false;
    }

    if (owed) {
        if (valid_symbols[pending]) {
            lexer->result_symbol = pending;
            return true;
        }
        newline = true;
    }

    if (may_break && newline) {
        return scan_block_break(lexer, newline);
    }

    switch (lexer->lookahead) {
        // The body of `if`, `while`, `for` and `match`. Where one may start, a
        // `{` is never a struct literal.
        case '{':
            if (valid_symbols[BODY_OPEN]) {
                advance(lexer);
                return accept(lexer, BODY_OPEN);
            }
            return false;

        case '(':
            if (valid_symbols[CALL_OPEN] && !newline) {
                advance(lexer);
                return accept(lexer, CALL_OPEN);
            }
            return false;

        case '[':
            if (valid_symbols[INDEX_OPEN] && !newline) {
                advance(lexer);
                return accept(lexer, INDEX_OPEN);
            }
            return false;

        // On a new line, `*x` starts a statement and `* x` continues one.
        case '*':
            if (!valid_symbols[INFIX_STAR]) {
                return false;
            }
            advance(lexer);
            lexer->mark_end(lexer);
            if (lexer->lookahead == '=' || (newline && is_tight(lexer))) {
                return false;
            }
            lexer->result_symbol = INFIX_STAR;
            return true;

        case '&':
            if (!valid_symbols[INFIX_AMP]) {
                return false;
            }
            advance(lexer);
            lexer->mark_end(lexer);
            if (lexer->lookahead == '&' || lexer->lookahead == '=' || lexer->lookahead == '!' ||
                (newline && is_tight(lexer))) {
                return false;
            }
            lexer->result_symbol = INFIX_AMP;
            return true;

        case 'a':
            if (!valid_symbols[INFIX_AUDIT] || newline || !consume_infix_audit(lexer, true)) {
                return false;
            }
            lexer->result_symbol = INFIX_AUDIT;
            return true;

        default:
            return false;
    }
}
