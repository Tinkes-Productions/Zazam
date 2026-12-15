using System;
using System.IO;
using System.Text;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// Reads <c>\n</c>-terminated UTF-8 lines from a stream with a hard length
    /// limit, so the app (or anything pretending to be it) cannot make the
    /// payload buffer without limit inside the game.
    /// </summary>
    public sealed class LineReader
    {
        private readonly Stream _stream;
        private readonly int _maxBytes;
        private readonly byte[] _buffer = new byte[4096];
        private int _start;
        private int _end;

        public LineReader(Stream stream, int maxBytes)
        {
            _stream = stream;
            _maxBytes = maxBytes;
        }

        /// <summary>
        /// The next line without its newline (a trailing <c>\r</c> is removed),
        /// or null at a clean end of stream. Throws <see cref="InvalidDataException"/>
        /// for a line that is too long, cut off, or not UTF-8.
        /// </summary>
        public string? ReadLine()
        {
            var line = new MemoryStream();
            while (true)
            {
                if (_start == _end)
                {
                    _start = 0;
                    _end = _stream.Read(_buffer, 0, _buffer.Length);
                    if (_end <= 0)
                    {
                        _end = 0;
                        if (line.Length == 0)
                        {
                            return null;
                        }
                        throw new InvalidDataException("The stream ended in the middle of a message.");
                    }
                }

                int newline = Array.IndexOf(_buffer, (byte)'\n', _start, _end - _start);
                int chunkEnd = newline >= 0 ? newline : _end;
                int chunkLength = chunkEnd - _start;
                if (line.Length + chunkLength > _maxBytes)
                {
                    throw new InvalidDataException("A message was longer than " + _maxBytes + " bytes.");
                }
                line.Write(_buffer, _start, chunkLength);
                _start = newline >= 0 ? newline + 1 : _end;

                if (newline >= 0)
                {
                    byte[] bytes = line.ToArray();
                    int length = bytes.Length;
                    if (length > 0 && bytes[length - 1] == (byte)'\r')
                    {
                        length--;
                    }
                    try
                    {
                        return Strict.GetString(bytes, 0, length);
                    }
                    catch (DecoderFallbackException)
                    {
                        throw new InvalidDataException("A message was not valid UTF-8 text.");
                    }
                }
            }
        }

        private static readonly UTF8Encoding Strict = new UTF8Encoding(false, true);
    }
}
