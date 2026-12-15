using System;
using System.Collections.Generic;
using System.Text;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// A parsed member path such as <c>instance.runStats[currency]</c> or
    /// <c>players[0].health</c>. Members are separated by dots, and each member
    /// can be followed by any number of <c>[index]</c> parts.
    /// </summary>
    public sealed class TargetPath
    {
        /// <summary>Most members one path may walk through.</summary>
        public const int MaxSegments = 32;

        private TargetPath(IReadOnlyList<PathSegment> segments, string text)
        {
            Segments = segments;
            Text = text;
        }

        public IReadOnlyList<PathSegment> Segments { get; }

        /// <summary>The path as it was written, for error messages.</summary>
        public string Text { get; }

        public override string ToString() => Text;

        /// <summary>
        /// Parses a path. Throws <see cref="ProtocolException"/> with code
        /// <c>bad-request</c> and the position of the first mistake.
        /// </summary>
        public static TargetPath Parse(string text)
        {
            var parser = new Parser(text);
            return new TargetPath(parser.ParseAll(), text);
        }

        private sealed class Parser
        {
            private readonly string _text;
            private int _pos;

            public Parser(string text)
            {
                _text = text;
            }

            public List<PathSegment> ParseAll()
            {
                if (_text.Length == 0)
                {
                    throw Error("The path is empty.");
                }
                var segments = new List<PathSegment>();
                while (true)
                {
                    if (segments.Count == MaxSegments)
                    {
                        throw Error("The path has more than " + MaxSegments + " parts.");
                    }
                    string member = ParseIdentifier();
                    var indexes = new List<PathIndex>();
                    while (_pos < _text.Length && _text[_pos] == '[')
                    {
                        indexes.Add(ParseIndex());
                    }
                    segments.Add(new PathSegment(member, indexes));

                    if (_pos == _text.Length)
                    {
                        return segments;
                    }
                    if (_text[_pos] != '.')
                    {
                        throw Error("Expected '.' or '[' at position " + (_pos + 1) + ".");
                    }
                    _pos++;
                }
            }

            /// <summary>A C# identifier: a letter or '_', then letters, digits or '_'.</summary>
            private string ParseIdentifier()
            {
                int start = _pos;
                if (_pos < _text.Length && (char.IsLetter(_text[_pos]) || _text[_pos] == '_'))
                {
                    _pos++;
                    while (_pos < _text.Length && (char.IsLetterOrDigit(_text[_pos]) || _text[_pos] == '_'))
                    {
                        _pos++;
                    }
                }
                if (_pos == start)
                {
                    throw Error("Expected a field or property name at position " + (start + 1) + ".");
                }
                return _text.Substring(start, _pos - start);
            }

            /// <summary><c>[3]</c>, <c>[currency]</c> or <c>["any text"]</c>.</summary>
            private PathIndex ParseIndex()
            {
                int open = _pos;
                _pos++; // '['
                PathIndex index;
                if (_pos < _text.Length && _text[_pos] == '"')
                {
                    index = new PathIndex(ParseQuoted(), false);
                }
                else
                {
                    int start = _pos;
                    while (_pos < _text.Length && IsBareKeyChar(_text[_pos]))
                    {
                        _pos++;
                    }
                    if (_pos == start)
                    {
                        throw Error("Expected an index or key at position " + (start + 1) + ".");
                    }
                    string key = _text.Substring(start, _pos - start);
                    index = new PathIndex(key, IsDigits(key));
                }
                if (_pos >= _text.Length || _text[_pos] != ']')
                {
                    throw Error("The '[' at position " + (open + 1) + " is not closed with ']'.");
                }
                _pos++;
                return index;
            }

            private string ParseQuoted()
            {
                int open = _pos;
                _pos++; // opening quote
                var sb = new StringBuilder();
                while (_pos < _text.Length)
                {
                    char c = _text[_pos++];
                    if (c == '"')
                    {
                        return sb.ToString();
                    }
                    if (c == '\\')
                    {
                        if (_pos < _text.Length && (_text[_pos] == '"' || _text[_pos] == '\\'))
                        {
                            sb.Append(_text[_pos++]);
                            continue;
                        }
                        throw Error("Only \\\" and \\\\ can be escaped, at position " + _pos + ".");
                    }
                    sb.Append(c);
                }
                throw Error("The quote at position " + (open + 1) + " is not closed.");
            }

            private static bool IsBareKeyChar(char c) =>
                (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '-';

            private static bool IsDigits(string s)
            {
                foreach (char c in s)
                {
                    if (c < '0' || c > '9')
                    {
                        return false;
                    }
                }
                return true;
            }

            private ProtocolException Error(string message) =>
                new ProtocolException(ErrorCodes.BadRequest, "Path \"" + _text + "\": " + message);
        }
    }

    /// <summary>One member of a path and the indexes that follow it.</summary>
    public sealed class PathSegment
    {
        public PathSegment(string member, IReadOnlyList<PathIndex> indexes)
        {
            Member = member;
            Indexes = indexes;
        }

        public string Member { get; }
        public IReadOnlyList<PathIndex> Indexes { get; }
    }

    /// <summary>
    /// The text inside <c>[...]</c>. Whether it is a list position or a
    /// dictionary key is decided later from the actual collection type.
    /// </summary>
    public sealed class PathIndex
    {
        public PathIndex(string text, bool isNumber)
        {
            Text = text;
            IsNumber = isNumber;
        }

        public string Text { get; }

        /// <summary>True for unquoted digits, which may be a list position.</summary>
        public bool IsNumber { get; }
    }
}
