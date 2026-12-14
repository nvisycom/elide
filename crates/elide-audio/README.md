# elide-audio

[![Build](https://img.shields.io/github/actions/workflow/status/nvisycom/elide/build.yml?branch=main&label=build%20%26%20test&style=flat-square)](https://github.com/nvisycom/elide/actions/workflows/build.yml)

Audio clip decode/encode and time-span redaction (silence, tone, remove): bytes
in, bytes out.

## Overview

An audio clip (WAV, MP3) carries sensitive speech across its timeline. This
crate opens a clip once and redacts named time spans over it: silence a span,
overlay a synthesized tone, or remove it outright, all named by a
`[start_ms, end_ms)` range. It performs no filesystem or network I/O and carries
no detection logic; a caller supplies clip bytes and receives the clip's
duration or redacted bytes.

Unlike a raster image, an audio clip is held as its encoded bytes rather than a
decoded sample buffer: it decodes to samples only on encode. WAV must re-encode
at its original sample format and bit depth, and MP3 derives its re-encode
bitrate from the original byte length, so both need the source bytes at encode
time. Redaction accumulates on the clip and applies in a single decode →
mutate → re-encode pass when the redacted bytes are produced.

With the `codec` feature, a clip's tags are taken off it at decode. When the
hidden-content policy keeps `properties`, the text ones (the text, comment, and
lyrics frames of an MP3's ID3v2.2, v2.3, or v2.4 tag or a WAV's `id3 ` chunk; a
WAV's `LIST/INFO` chunks) are surfaced as a text part of that class, a segment
for each value and for each comment, lyrics, or user-defined frame's
description, labelled by what it holds. ID3v2 frames are read in v2.4's form
(v2.2 and v2.3 frames under their v2.4 ids, v2.3's year, date, and time as one
timestamp), so a clip written back unredacted reads the same. A segment is named
by its tag's id alone, numbered when the id repeats (`TPE1`, `TPE1#2`, `IART`),
with a frame's further values and its description beneath it (`TPE1/2`,
`TXXX/description`), never by what the tag reads. They are written back on
encode: an MP3's as an ID3v2.4 tag, a WAV's as a `LIST/INFO` chunk, each value
in the encoding it was read in, and an `id3 ` chunk. A tag redacted to nothing
is removed, and the output is checked to carry exactly the tags written back.
Otherwise they are stripped and recorded. What cannot be written back field by
field (cover art and other binary frames, a v2.3 size frame, ID3v1, APEv2, and
Lyrics3 blocks, broadcast and XMP chunks, a LAME tag's encoder version) is
always stripped and recorded as `properties`, one item per frame, chunk, or
block, and a WAV's padding chunks as `prior_version`.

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
