# elide-mail

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build%20%26%20test&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)

The email format handlers: single messages (EML) and mailboxes (mbox).

The crate is being built up: it holds the header field readers and writers
(RFC 5322 addresses and text, RFC 2047 encoded words, RFC 2045/2231 MIME
parameters) and the transfer encodings, a message's outline of parts, and the sanitizer
that takes a message's hidden content out, which the EML format will be built
on. No format is registered yet.
