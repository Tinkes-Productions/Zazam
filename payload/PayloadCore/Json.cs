using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// A small, strict JSON reader. Unity's Mono has no System.Text.Json, and
    /// the game's own JSON library cannot be relied on, so the payload brings
    /// its own. Objects become <c>Dictionary&lt;string, object?&gt;</c>, arrays
    /// <c>List&lt;object?&gt;</c>, numbers <c>long</c> (no fraction or exponent)
    /// or <c>double</c>, and the rest string, bool or null.
    /// </summary>
    public sealed class JsonReader
    {
        /// <summary>How deeply objects and arrays may nest.</summary>
        public const int MaxDepth = 16;

        private readonly string _text;
        private int _pos;

        private JsonReader(string text)
        {
            _text = text;
        }

        /// <summary>Parses one complete JSON value. Throws <see cref="FormatException"/> on any error.</summary>
        public static object? Parse(string text)
        {
            var reader = new JsonReader(text);
            reader.SkipWhitespace();
            var value = reader.ReadValue(0);
            reader.SkipWhitespace();
            if (reader._pos != text.Length)
            {
                throw reader.Error("unexpected text after the value");
            }
            return value;
        }

        private object? ReadValue(int depth)
        {
            if (_pos >= _text.Length)
            {
                throw Error("unexpected end of text");
            }
            char c = _text[_pos];
            switch (c)
            {
                case '{': return ReadObject(depth + 1);
                case '[': return ReadArray(depth + 1);
                case '"': return ReadString();
                case 't': ExpectWord("true"); return true;
                case 'f': ExpectWord("false"); return false;
                case 'n': ExpectWord("null"); return null;
                default:
                    if (c == '-' || (c >= '0' && c <= '9'))
                    {
                        return ReadNumber();
                    }
                    throw Error("unexpected character '" + c + "'");
            }
        }

        private Dictionary<string, object?> ReadObject(int depth)
        {
            CheckDepth(depth);
            _pos++; // {
            var result = new Dictionary<string, object?>(StringComparer.Ordinal);
            SkipWhitespace();
            if (TryConsume('}'))
            {
                return result;
            }
            while (true)
            {
                SkipWhitespace();
                if (_pos >= _text.Length || _text[_pos] != '"')
                {
                    throw Error("expected a property name");
                }
                string key = ReadString();
                if (result.ContainsKey(key))
                {
                    throw Error("duplicate property \"" + key + "\"");
                }
                SkipWhitespace();
                Expect(':');
                SkipWhitespace();
                result[key] = ReadValue(depth);
                SkipWhitespace();
                if (TryConsume('}'))
                {
                    return result;
                }
                Expect(',');
            }
        }

        private List<object?> ReadArray(int depth)
        {
            CheckDepth(depth);
            _pos++; // [
            var result = new List<object?>();
            SkipWhitespace();
            if (TryConsume(']'))
            {
                return result;
            }
            while (true)
            {
                SkipWhitespace();
                result.Add(ReadValue(depth));
                SkipWhitespace();
                if (TryConsume(']'))
                {
                    return result;
                }
                Expect(',');
            }
        }

        private string ReadString()
        {
            _pos++; // opening quote
            var sb = new StringBuilder();
            while (true)
            {
                if (_pos >= _text.Length)
                {
                    throw Error("unterminated string");
                }
                char c = _text[_pos++];
                if (c == '"')
                {
                    return sb.ToString();
                }
                if (c < 0x20)
                {
                    throw Error("control character in string");
                }
                if (c != '\\')
                {
                    sb.Append(c);
                    continue;
                }
                if (_pos >= _text.Length)
                {
                    throw Error("unterminated escape");
                }
                char e = _text[_pos++];
                switch (e)
                {
                    case '"': sb.Append('"'); break;
                    case '\\': sb.Append('\\'); break;
                    case '/': sb.Append('/'); break;
                    case 'b': sb.Append('\b'); break;
                    case 'f': sb.Append('\f'); break;
                    case 'n': sb.Append('\n'); break;
                    case 'r': sb.Append('\r'); break;
                    case 't': sb.Append('\t'); break;
                    case 'u':
                        if (_pos + 4 > _text.Length
                            || !ushort.TryParse(_text.Substring(_pos, 4), NumberStyles.AllowHexSpecifier, CultureInfo.InvariantCulture, out ushort code))
                        {
                            throw Error("bad \\u escape");
                        }
                        sb.Append((char)code);
                        _pos += 4;
                        break;
                    default:
                        throw Error("unknown escape \\" + e);
                }
            }
        }

        private object ReadNumber()
        {
            int start = _pos;
            if (_text[_pos] == '-')
            {
                _pos++;
            }
            // JSON allows no leading zeros, except a single 0.
            if (_pos < _text.Length && _text[_pos] == '0')
            {
                _pos++;
            }
            else if (!ReadDigits())
            {
                throw Error("bad number");
            }
            bool isFloat = false;
            if (_pos < _text.Length && _text[_pos] == '.')
            {
                isFloat = true;
                _pos++;
                if (!ReadDigits())
                {
                    throw Error("bad number");
                }
            }
            if (_pos < _text.Length && (_text[_pos] == 'e' || _text[_pos] == 'E'))
            {
                isFloat = true;
                _pos++;
                if (_pos < _text.Length && (_text[_pos] == '+' || _text[_pos] == '-'))
                {
                    _pos++;
                }
                if (!ReadDigits())
                {
                    throw Error("bad number");
                }
            }
            string token = _text.Substring(start, _pos - start);
            if (!isFloat)
            {
                if (long.TryParse(token, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out long l))
                {
                    return l;
                }
                throw Error("integer out of range");
            }
            if (double.TryParse(token, NumberStyles.Float, CultureInfo.InvariantCulture, out double d)
                && !double.IsInfinity(d) && !double.IsNaN(d))
            {
                return d;
            }
            throw Error("number out of range");
        }

        private bool ReadDigits()
        {
            int start = _pos;
            while (_pos < _text.Length && _text[_pos] >= '0' && _text[_pos] <= '9')
            {
                _pos++;
            }
            return _pos > start;
        }

        private void ExpectWord(string word)
        {
            if (string.CompareOrdinal(_text, _pos, word, 0, word.Length) != 0)
            {
                throw Error("unexpected word");
            }
            _pos += word.Length;
        }

        private void Expect(char c)
        {
            if (!TryConsume(c))
            {
                throw Error("expected '" + c + "'");
            }
        }

        private bool TryConsume(char c)
        {
            if (_pos < _text.Length && _text[_pos] == c)
            {
                _pos++;
                return true;
            }
            return false;
        }

        private void SkipWhitespace()
        {
            while (_pos < _text.Length)
            {
                char c = _text[_pos];
                if (c != ' ' && c != '\t' && c != '\n' && c != '\r')
                {
                    return;
                }
                _pos++;
            }
        }

        private void CheckDepth(int depth)
        {
            if (depth > MaxDepth)
            {
                throw Error("nested too deeply");
            }
        }

        private FormatException Error(string what)
        {
            return new FormatException("Invalid JSON at position " + _pos + ": " + what + ".");
        }
    }

    /// <summary>Writes the few JSON pieces the payload sends.</summary>
    public static class JsonWriter
    {
        /// <summary>Appends a quoted, escaped JSON string.</summary>
        public static void WriteString(StringBuilder sb, string value)
        {
            sb.Append('"');
            foreach (char c in value)
            {
                switch (c)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    case '\n': sb.Append("\\n"); break;
                    case '\r': sb.Append("\\r"); break;
                    case '\t': sb.Append("\\t"); break;
                    default:
                        if (c < 0x20)
                        {
                            sb.Append("\\u").Append(((int)c).ToString("x4", CultureInfo.InvariantCulture));
                        }
                        else
                        {
                            sb.Append(c);
                        }
                        break;
                }
            }
            sb.Append('"');
        }

        /// <summary>
        /// Appends a number or bool. Floats always get a decimal point (100.0,
        /// not 100), so the app reads them back as floats and not integers.
        /// </summary>
        public static void WriteValue(StringBuilder sb, object value)
        {
            switch (value)
            {
                case bool b:
                    sb.Append(b ? "true" : "false");
                    break;
                case int i:
                    sb.Append(i.ToString(CultureInfo.InvariantCulture));
                    break;
                case long l:
                    sb.Append(l.ToString(CultureInfo.InvariantCulture));
                    break;
                case float f:
                    AppendFloat(sb, f, f.ToString("R", CultureInfo.InvariantCulture));
                    break;
                case double d:
                    AppendFloat(sb, d, d.ToString("R", CultureInfo.InvariantCulture));
                    break;
                default:
                    throw new ArgumentException("Only bool, int, long, float and double can be sent.");
            }
        }

        /// <summary>The value as <see cref="WriteValue"/> writes it, as a string.</summary>
        public static string ValueText(object value)
        {
            var sb = new StringBuilder();
            WriteValue(sb, value);
            return sb.ToString();
        }

        private static void AppendFloat(StringBuilder sb, double value, string text)
        {
            if (double.IsNaN(value) || double.IsInfinity(value))
            {
                throw new ArgumentException("NaN and infinity cannot be sent.");
            }
            sb.Append(text);
            if (text.IndexOf('.') < 0 && text.IndexOf('E') < 0 && text.IndexOf('e') < 0)
            {
                sb.Append(".0");
            }
        }
    }
}
