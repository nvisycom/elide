# elide-mail

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build%20%26%20test&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)

The email format handlers: single messages (EML) and mailboxes (mbox).

## Overview

A message is read as two kinds of content. Its header fields a reader shows
are a text stream: each display name, address, comment, subject, part
`Content-ID`, and attachment filename is an item detection reads, read from the field's raw
bytes (quoted strings unquoted, RFC 2047 encoded words and RFC 2231 parameter
values decoded, folds unfolded) and mapped back onto them, so an entity a
reviewer marks in the raw message lands on its item. `Date` and `Resent-Date`
are kept as written, only their comments read, until dates are read as
values (#469). Each of its bodies is a blob: the HTML
body is redacted by the HTML format, a text body or attachment by the text
format, any other attachment by the format its filename or type names, and a
forwarded message by this one. A blob no format reads is removed from the
message, so nothing is shipped unredacted.

Encode writes back only what changed. Of a header item a redaction changed, only
the changed stretch is written, escaped for where it lands (a quoted string's
inside, a name's words, a percent-encoded parameter), when it can be written
there as it is; else the item alone is written again, a display name as a quoted
string or RFC 2047 encoded words. The rest of the field stays as written. An
address a redaction left unreadable is written as a stand-in that stays a valid
address, derived from the replacement alone: `[EMAIL_ADDRESS]` is written
`EMAIL_ADDRESS@redacted.invalid`, so a stand-in is as consistent across messages
as the operator that wrote it. An mbox envelope sender takes the same stand-in.
A text body is handed to its format in the charset it declares, and written back
in the one it comes back in: its own, unless a redaction wrote a character it
lacks, when its `Content-Type` is written again to declare the new one. A
changed body keeps its transfer encoding unless its new bytes cannot travel
under it, then text is written quoted-printable and anything else base64, but
for a forwarded message: a `message/rfc822` one takes only an identity encoding,
so it is declared `binary`, while a `message/global` one is written base64. A
removed part goes with the delimiter line that opened it. Every other byte stays
as written.

Before a message is read, it is sanitized under the caller's
`HiddenContentPolicy`:

- An encrypted message or part is refused: it cannot be read.
- A signed part is unwrapped to what it signs, as any redaction breaks the
  signature, which names its signer. Only the MIME fields of what it signs
  take its place, so the message keeps its own sender and subject, and an
  attachment keeps its disposition and filename. An opaque signature (S/MIME
  `signed-data`), which holds what it signs inside it, is refused, as it
  cannot be unwrapped.
- A multipart's preamble and epilogue, the text before its first part and
  after its last, are taken out: no reader shows them.
- Of the versions a `multipart/alternative` offers, only the last holding HTML
  is kept: the others are undisplayed copies of the same text, each a further
  chance to leave a name behind. When none holds HTML, every version is kept
  and sanitized.
- Header fields are kept by role: those a reader shows, and the structure
  MIME needs. The transport trace (`Received`, `X-Originating-IP`, the
  delivery addresses) is `transport` content and the mailer and the
  organization are `properties`, which the policy keeps or strips by kind;
  message identifiers, DKIM and ARC signatures, read-receipt and list
  links, and every field no reader shows are always stripped. A part's
  `Content-Location` is stripped too, but in a `multipart/related`, where it
  places the part as a `Content-ID` does and is read as one.

Every encoded message must pass the same sanitizer unchanged. An mbox is read
as a blob per message, its `>From ` quoting taken off and put back; its
envelope lines are its `transport` trace, written neutral unless the policy
keeps `transport`.

`eml_format()` and `mbox_format()` are behind the `eml` and `mbox` features;
`elide-format`'s `FormatRegistry::with_builtin` wires the enabled ones in. A
message's bodies are read by the other formats the registry holds, so register
HTML and TXT alongside.

## Documentation

See [`docs/`](../../docs/) for architecture, security, and API documentation.

## Changelog

See [CHANGELOG.md](../../CHANGELOG.md) for release notes and version history.

## License

Apache 2.0 License, see [LICENSE](../../LICENSE)

## Support

- **Documentation**: [docs.nvisy.com](https://docs.nvisy.com)
- **Issues**: [GitHub Issues](https://github.com/nvisycom/elide/issues)
- **Email**: [hello@nvisy.com](mailto:hello@nvisy.com)
