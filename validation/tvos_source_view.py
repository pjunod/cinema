"""What the Apple TV compiler reads of a Swift file.

The iPhone and Apple TV apps share clients/apple/Sources. Code under an
inactive `#if os(iOS)` and comments never reach the Apple TV build, so a change
confined to them cannot change what a TV journey ran.

`tvos_view` returns a file's text without either. Two equal views compile to the
same program. This is not a Swift parser: wherever the text could be read two
ways it raises `Unclear`, and the caller must then compare the raw bytes.
"""
from __future__ import annotations

import re

OPEN = re.compile(r'(#*)("""|")')
DIRECTIVE = re.compile(r'#(if|elseif|else|endif)\b(.*)', re.DOTALL)
MULTILINE_OPENING = re.compile(r'[ \t]*\n')
PLAIN_ESCAPED_NAME = re.compile(r'`\w+`')
# A value here names a source position, so moving a line changes the program.
# `#sourceLocation` rewrites those positions.
POSITION = re.compile(r'#(?:line|column|file|fileID|filePath|function|dsohandle|sourceLocation)\b')
CONDITION = re.compile(r'\s*([A-Za-z_]\w*\([^()]*\)|[A-Za-z_]\w*|&&|\|\||!|\(|\))')
NEWLINE_IN_STRING = '\0'


class Unclear(ValueError):
    """The text has more than one possible reading; compare the bytes instead."""


def _condition(text):
    """True or False when `os(...)` alone settles it on tvOS, else None."""
    tokens, at = [], 0
    text = text.strip()
    while at < len(text):
        match = CONDITION.match(text, at)
        if not match:
            raise Unclear('Unreadable compilation condition')
        tokens.append(match[1])
        at = match.end()

    def take(expected=None):
        if not tokens or (expected and tokens[0] != expected):
            raise Unclear('Unreadable compilation condition')
        return tokens.pop(0)

    def atom():
        token = take()
        if token == '!':
            value = atom()
            return None if value is None else not value
        if token == '(':
            value = either()
            take(')')
            return value
        if token in ('&&', '||', ')'):
            raise Unclear('Unreadable compilation condition')
        platform = re.fullmatch(r'os\(\s*(\w+)\s*\)', token)
        return platform[1] == 'tvOS' if platform else None

    def both():
        value = atom()
        while tokens and tokens[0] == '&&':
            take()
            other = atom()
            value = False if False in (value, other) else None if None in (value, other) else True
        return value

    def either():
        value = both()
        while tokens and tokens[0] == '||':
            take()
            other = both()
            value = True if True in (value, other) else None if None in (value, other) else False
        return value

    result = either()
    if tokens:
        raise Unclear('Unreadable compilation condition')
    return result


def _string_end(text, start):
    """The offset after the string literal that opens at `start`."""
    opening = OPEN.match(text, start)
    closing, escape = opening[2] + opening[1], '\\' + opening[1]
    single, at = opening[2] == '"', opening.end()
    if not single and not MULTILINE_OPENING.match(text, at):
        raise Unclear('Three quotes that open no multi-line string')  # #"""# is one quote
    while at < len(text):
        if text.startswith(escape + '(', at):
            at, depth = at + len(escape) + 1, 1
            while depth:
                if at >= len(text) or (single and text[at] == '\n') or text.startswith(('//', '/*'), at):
                    raise Unclear('Unreadable string interpolation')
                if OPEN.match(text, at):
                    at = _string_end(text, at)
                    continue
                depth += {'(': 1, ')': -1}.get(text[at], 0)
                at += 1
        elif text.startswith(escape, at):
            at += len(escape) + 1
        elif text.startswith(closing, at):
            return at + len(closing)
        elif single and text[at] == '\n':
            raise Unclear('String literal does not end on its line')
        else:
            at += 1
    raise Unclear('String literal does not end')


def _comment_end(text, start):
    depth, at = 1, start + 2
    while depth:
        close, nested = text.find('*/', at), text.find('/*', at)
        if close < 0:
            raise Unclear('Comment does not end')
        if 0 <= nested < close:
            depth, at = depth + 1, nested + 2
        else:
            depth, at = depth - 1, close + 2
    return at


def _starts_line(kept):
    for piece in reversed(kept):
        if '\n' in piece:
            return not piece[piece.rindex('\n') + 1:].strip()
        if piece.strip():
            return False
    return True


def _without_comments(text):
    """Comments become the whitespace Swift reads them as; strings stay whole."""
    kept, at = [], 0
    while at < len(text):
        if text.startswith('//', at):
            end = text.find('\n', at)
            at = len(text) if end < 0 else end
        elif text.startswith('/*', at):
            end = _comment_end(text, at)
            kept.append('\n' if '\n' in text[at:end] else ' ')
            at = end
        elif OPEN.match(text, at):
            end = _string_end(text, at)
            kept.append(text[at:end].replace('\n', NEWLINE_IN_STRING))
            at = end
        elif text[at] == '`':
            name = PLAIN_ESCAPED_NAME.match(text, at)
            if not name:
                raise Unclear('Raw identifier')  # it may hold //, braces or quotes
            kept.append(name[0])
            at = name.end()
        else:
            if text[at] == '/' or text.startswith('#/', at):
                # Division has a space on both sides here. Anything else could
                # open a regular expression, whose quotes are not strings.
                if not (text[at - 1:at] == ' ' and text[at + 1:at + 2] in (' ', '=')):
                    raise Unclear('Possible regular expression literal')
            if DIRECTIVE.match(text, at) and not _starts_line(kept):
                raise Unclear('Compilation condition after other code')
            kept.append(text[at])
            at += 1
    return ''.join(kept)


def closing_brace(view):
    """The offset of the brace that closes the one `view` opens with."""
    depth = at = 0
    while at < len(view):
        if OPEN.match(view, at):
            at = _string_end(view, at)
            continue
        depth += {'{': 1, '}': -1}.get(view[at], 0)
        if depth == 0:
            return at
        at += 1
    raise Unclear('Unbalanced braces')


def tvos_view(data):
    """The lines of a Swift source that an Apple TV build compiles."""
    try:
        text = data.decode('utf-8')
    except UnicodeDecodeError:
        raise Unclear('Source is not UTF-8') from None
    if NEWLINE_IN_STRING in text or '\r' in text:
        raise Unclear('Source has unusual control characters')
    # Each open #if: [value of this branch, value of the branches before it].
    # A value is True, False, or None when tvOS alone does not settle it.
    kept, stack = [], []
    for line in _without_comments(text).split('\n'):
        words = line.strip()
        if not words:
            continue
        directive = DIRECTIVE.fullmatch(words)
        if not directive:
            if words.startswith('#') and re.match(r'#\s', words):
                raise Unclear('Unreadable directive')
            if all(value is not False for value, _ in stack):
                kept.append(line.rstrip())
            continue
        kind, rest = directive.groups()
        outer = stack if kind == 'if' else stack[:-1]
        if kind != 'if' and not stack:
            raise Unclear('Unbalanced compilation condition')
        if kind in ('else', 'endif') and rest.strip():
            raise Unclear('Text after a compilation condition')
        if kind == 'if':
            stack.append([_condition(rest), False])
            open_question = stack[-1][0] is None
        elif kind == 'endif':
            value, before = stack.pop()
            open_question = value is None or before is None
        else:
            value, before = stack[-1]
            before = True if True in (value, before) else None if None in (value, before) else False
            now = True if kind == 'else' else _condition(rest)
            if before is True:
                now = False
            elif before is None and now is True:
                now = None
            if kind == 'elseif' and before is False and now is None:
                # Its #if is not in the view, so nothing would show which one it continues.
                raise Unclear('Unsettled #elseif after a settled #if')
            stack[-1] = [now, before]
            open_question = before is None or now is None
        # An unsettled condition keeps its own lines and every branch it leaves open.
        if open_question and all(value is not False for value, _ in outer):
            kept.append(words)
    if stack:
        raise Unclear('Unbalanced compilation condition')
    view = '\n'.join(kept)
    if POSITION.search(view):
        raise Unclear('Source position is part of the program')
    return view.replace(NEWLINE_IN_STRING, '\n')
