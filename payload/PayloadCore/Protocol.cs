using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// The payload side of the named pipe protocol. Must stay in step with the
    /// Rust <c>zazam-ipc</c> crate; both test suites read the same example
    /// files in <c>crates/ipc/tests/vectors</c>.
    /// </summary>
    public static class Protocol
    {
        public const int Version = 2;
        public const int MaxMessageBytes = 64 * 1024;
        public const int MaxNameLength = 256;
        public const int TokenLength = 32;
        /// <summary>Error messages are cut to this length, so replies stay small.</summary>
        public const int MaxErrorMessageLength = 1000;

        /// <summary>
        /// Parses and checks one request line. Throws <see cref="ProtocolException"/>
        /// with code <c>bad-request</c> for anything that is not a valid request.
        /// </summary>
        public static Request ParseRequest(string line)
        {
            if (Encoding.UTF8.GetByteCount(line) > MaxMessageBytes)
            {
                throw BadRequest("The message is longer than " + MaxMessageBytes + " bytes.");
            }

            object? parsed;
            try
            {
                parsed = JsonReader.Parse(line);
            }
            catch (FormatException e)
            {
                throw BadRequest(e.Message);
            }
            if (!(parsed is Dictionary<string, object?> obj))
            {
                throw BadRequest("The message is not a JSON object.");
            }

            long seq = RequireSeq(obj);
            string cmd = RequireString(obj, "cmd");
            switch (cmd)
            {
                case "hello":
                    AllowOnly(obj, "seq", "cmd", "token", "protocol");
                    string token = RequireString(obj, "token");
                    if (!IsValidToken(token))
                    {
                        throw BadRequest("The session token must be " + TokenLength + " lowercase hex characters.");
                    }
                    long protocol = RequireLong(obj, "protocol");
                    return new Request(seq, CommandKind.Hello, token, protocol, null);
                case "get":
                    AllowOnly(obj, "seq", "cmd", "target");
                    return new Request(seq, CommandKind.Get, null, 0, ParseTarget(obj));
                case "set":
                    AllowOnly(obj, "seq", "cmd", "target", "value");
                    return new Request(seq, CommandKind.Set, ParseTarget(obj), RequireValue(obj, "value"));
                case "freeze":
                    AllowOnly(obj, "seq", "cmd", "target", "value", "keepEach", "refillBelow");
                    bool keepEach = false;
                    if (obj.TryGetValue("keepEach", out object? rawKeep))
                    {
                        if (!(rawKeep is bool k))
                        {
                            throw BadRequest("keepEach must be true or false.");
                        }
                        keepEach = k;
                    }
                    double refillBelow = 0;
                    if (obj.TryGetValue("refillBelow", out object? rawRefill))
                    {
                        if (!(rawRefill is long || rawRefill is double))
                        {
                            throw BadRequest("refillBelow must be a number.");
                        }
                        refillBelow = Convert.ToDouble(rawRefill, CultureInfo.InvariantCulture);
                        if (!(refillBelow >= 1 && refillBelow <= 99))
                        {
                            throw BadRequest("refillBelow must be a percent from 1 to 99.");
                        }
                    }
                    return new Request(seq, CommandKind.Freeze, ParseTarget(obj), RequireValue(obj, "value"), keepEach, refillBelow);
                case "unfreeze":
                    AllowOnly(obj, "seq", "cmd", "target");
                    return new Request(seq, CommandKind.Unfreeze, null, 0, ParseTarget(obj));
                case "discover":
                    AllowOnly(obj, "seq", "cmd");
                    return new Request(seq, CommandKind.Discover, null, 0, null);
                case "status":
                    AllowOnly(obj, "seq", "cmd");
                    return new Request(seq, CommandKind.Status, null, 0, null);
                case "unload":
                    AllowOnly(obj, "seq", "cmd");
                    return new Request(seq, CommandKind.Unload, null, 0, null);
                default:
                    throw BadRequest("Unknown command \"" + Shorten(cmd) + "\".");
            }
        }

        /// <summary>The <c>seq</c> of a line, if it has one, so even a bad request gets a matching error reply.</summary>
        public static long? TryGetSeq(string line)
        {
            try
            {
                if (JsonReader.Parse(line) is Dictionary<string, object?> obj
                    && obj.TryGetValue("seq", out object? seq) && seq is long l && l >= 0)
                {
                    return l;
                }
            }
            catch (FormatException)
            {
            }
            return null;
        }

        /// <summary>Compares tokens in constant time, so timing reveals nothing about the right one.</summary>
        public static bool TokensEqual(string expected, string given)
        {
            if (expected.Length != given.Length)
            {
                return false;
            }
            int diff = 0;
            for (int i = 0; i < expected.Length; i++)
            {
                diff |= expected[i] ^ given[i];
            }
            return diff == 0;
        }

        public static bool IsValidToken(string token)
        {
            if (token.Length != TokenLength)
            {
                return false;
            }
            foreach (char c in token)
            {
                bool hex = (c >= '0' && c <= '9') || (c >= 'a' && c <= 'f');
                if (!hex)
                {
                    return false;
                }
            }
            return true;
        }

        /// <summary><c>{"seq":1,"ok":true}</c></summary>
        public static string OkReply(long seq)
        {
            var sb = Start(seq, true);
            return Finish(sb);
        }

        /// <summary><c>{"seq":1,"ok":true,"value":100}</c>. Value must be bool, int, long, float or double.</summary>
        public static string ValueReply(long seq, object value)
        {
            return ValueReply(seq, value, 1);
        }

        /// <summary>
        /// <c>{"seq":1,"ok":true,"value":100,"count":3}</c>: the first instance's
        /// value and how many instances matched. A count of 1 is left out.
        /// </summary>
        public static string ValueReply(long seq, object value, int count)
        {
            if (count < 1)
            {
                throw new ArgumentOutOfRangeException(nameof(count), "A value reply needs at least one instance.");
            }
            var sb = Start(seq, true);
            sb.Append(",\"value\":");
            JsonWriter.WriteValue(sb, value);
            if (count > 1)
            {
                sb.Append(",\"count\":").Append(count.ToString(CultureInfo.InvariantCulture));
            }
            return Finish(sb);
        }

        /// <summary><c>{"seq":1,"ok":true,"written":3}</c>: how many instances a set or freeze wrote to.</summary>
        public static string WrittenReply(long seq, int count)
        {
            if (count < 1)
            {
                throw new ArgumentOutOfRangeException(nameof(count), "A written reply needs at least one instance.");
            }
            var sb = Start(seq, true);
            sb.Append(",\"written\":").Append(count.ToString(CultureInfo.InvariantCulture));
            return Finish(sb);
        }

        /// <summary>
        /// <c>{"seq":1,"ok":true,"found":[{"class":"PlayerHealth","path":"health","scope":"all","kind":"health","valueType":"int","value":100,"count":1,"score":24}]}</c>:
        /// the values <see cref="ValueFinder"/> found, best first. <c>value</c>
        /// is left out when it could not be read, <c>max</c> is only there
        /// (as true) for a limit like <c>maxHealth</c>. The list is cut short
        /// if it would not fit in one message.
        /// </summary>
        public static string FoundReply(long seq, IReadOnlyList<FoundValue> found)
        {
            var items = new List<string>(found.Count);
            int size = 64;
            foreach (FoundValue f in found)
            {
                string item = FoundItem(f);
                int bytes = Encoding.UTF8.GetByteCount(item) + 1;
                if (size + bytes > MaxMessageBytes)
                {
                    break;
                }
                size += bytes;
                items.Add(item);
            }
            var sb = Start(seq, true);
            sb.Append(",\"found\":[").Append(string.Join(",", items)).Append(']');
            return Finish(sb);
        }

        private static string FoundItem(FoundValue f)
        {
            var sb = new StringBuilder(160);
            sb.Append("{\"class\":");
            JsonWriter.WriteString(sb, f.ClassName);
            sb.Append(",\"path\":");
            JsonWriter.WriteString(sb, f.Path);
            sb.Append(",\"scope\":");
            JsonWriter.WriteString(sb, f.Scope == Scope.Static ? "static" : "all");
            sb.Append(",\"kind\":");
            JsonWriter.WriteString(sb, f.Kind);
            sb.Append(",\"valueType\":");
            JsonWriter.WriteString(sb, f.ValueType);
            if (f.Value != null)
            {
                sb.Append(",\"value\":");
                JsonWriter.WriteValue(sb, f.Value);
            }
            sb.Append(",\"count\":").Append(f.Count.ToString(CultureInfo.InvariantCulture));
            sb.Append(",\"score\":").Append(f.Score.ToString(CultureInfo.InvariantCulture));
            if (f.IsMax)
            {
                sb.Append(",\"max\":true");
            }
            if (f.Label != null)
            {
                sb.Append(",\"label\":");
                JsonWriter.WriteString(sb, f.Label);
            }
            sb.Append('}');
            return sb.ToString();
        }

        /// <summary><c>{"seq":1,"ok":true,"status":{...}}</c></summary>
        public static string StatusReply(long seq, string payloadVersion, string unityVersion)
        {
            var sb = Start(seq, true);
            sb.Append(",\"status\":{\"protocol\":").Append(Version);
            sb.Append(",\"payloadVersion\":");
            JsonWriter.WriteString(sb, payloadVersion);
            sb.Append(",\"unityVersion\":");
            JsonWriter.WriteString(sb, unityVersion);
            sb.Append('}');
            return Finish(sb);
        }

        /// <summary><c>{"seq":1,"ok":false,"error":{"code":"...","message":"..."}}</c></summary>
        public static string ErrorReply(long seq, string code, string message)
        {
            if (message.Length > MaxErrorMessageLength)
            {
                int cut = MaxErrorMessageLength;
                // Never split a surrogate pair: the app's JSON reader refuses a lone half.
                if (char.IsHighSurrogate(message[cut - 1]))
                {
                    cut--;
                }
                message = message.Substring(0, cut);
            }
            var sb = Start(seq, false);
            sb.Append(",\"error\":{\"code\":");
            JsonWriter.WriteString(sb, code);
            sb.Append(",\"message\":");
            JsonWriter.WriteString(sb, message);
            sb.Append('}');
            return Finish(sb);
        }

        private static StringBuilder Start(long seq, bool ok)
        {
            var sb = new StringBuilder(64);
            sb.Append("{\"seq\":").Append(seq.ToString(System.Globalization.CultureInfo.InvariantCulture));
            sb.Append(ok ? ",\"ok\":true" : ",\"ok\":false");
            return sb;
        }

        private static string Finish(StringBuilder sb)
        {
            sb.Append('}');
            return sb.ToString();
        }

        private static Target ParseTarget(Dictionary<string, object?> obj)
        {
            if (!obj.TryGetValue("target", out object? raw) || !(raw is Dictionary<string, object?> t))
            {
                throw BadRequest("The request has no target object.");
            }
            AllowOnly(t, "class", "path", "scope", "localCheck");
            string cls = RequireName(t, "class");
            string path = RequireName(t, "path");
            Scope scope;
            switch (RequireString(t, "scope"))
            {
                case "static": scope = Scope.Static; break;
                case "all": scope = Scope.All; break;
                case "local-player": scope = Scope.LocalPlayer; break;
                default: throw BadRequest("Unknown scope.");
            }
            LocalCheck? localCheck = null;
            if (t.TryGetValue("localCheck", out object? rawCheck))
            {
                if (scope != Scope.LocalPlayer)
                {
                    throw BadRequest("A local player check only goes with scope local-player.");
                }
                if (!(rawCheck is Dictionary<string, object?> c))
                {
                    throw BadRequest("localCheck must be an object.");
                }
                AllowOnly(c, "path", "equals");
                localCheck = new LocalCheck(RequireName(c, "path"), RequireValue(c, "equals"));
            }
            return new Target(cls, path, scope, localCheck);
        }

        /// <summary>A bool, a whole number (long) or a finite decimal number (double).</summary>
        private static object RequireValue(Dictionary<string, object?> obj, string key)
        {
            if (obj.TryGetValue(key, out object? v) && (v is bool || v is long || v is double))
            {
                return v;
            }
            throw BadRequest("\"" + key + "\" must be true, false or a number.");
        }

        private static string RequireName(Dictionary<string, object?> obj, string key)
        {
            string text = RequireString(obj, key);
            if (text.Trim().Length == 0)
            {
                throw BadRequest("The " + key + " is empty.");
            }
            if (text.Length > MaxNameLength)
            {
                throw BadRequest("The " + key + " is longer than " + MaxNameLength + " characters.");
            }
            foreach (char c in text)
            {
                if (char.IsControl(c))
                {
                    throw BadRequest("The " + key + " contains control characters.");
                }
            }
            return text;
        }

        private static long RequireSeq(Dictionary<string, object?> obj)
        {
            long seq = RequireLong(obj, "seq");
            if (seq < 0)
            {
                throw BadRequest("seq must not be negative.");
            }
            return seq;
        }

        private static long RequireLong(Dictionary<string, object?> obj, string key)
        {
            if (obj.TryGetValue(key, out object? v) && v is long l)
            {
                return l;
            }
            throw BadRequest("\"" + key + "\" must be a whole number.");
        }

        private static string RequireString(Dictionary<string, object?> obj, string key)
        {
            if (obj.TryGetValue(key, out object? v) && v is string s)
            {
                return s;
            }
            throw BadRequest("\"" + key + "\" must be a string.");
        }

        private static void AllowOnly(Dictionary<string, object?> obj, params string[] keys)
        {
            foreach (string key in obj.Keys)
            {
                if (Array.IndexOf(keys, key) < 0)
                {
                    throw BadRequest("Unexpected property \"" + Shorten(key) + "\".");
                }
            }
        }

        private static string Shorten(string text)
        {
            return text.Length <= 40 ? text : text.Substring(0, 40) + "...";
        }

        private static ProtocolException BadRequest(string message)
        {
            return new ProtocolException(ErrorCodes.BadRequest, message);
        }
    }

    /// <summary>Error codes sent to the app. Same names as <c>ErrorCode</c> in Rust.</summary>
    public static class ErrorCodes
    {
        public const string BadRequest = "bad-request";
        public const string Unauthorized = "unauthorized";
        public const string UnsupportedProtocol = "unsupported-protocol";
        public const string ClassNotFound = "class-not-found";
        public const string MemberNotFound = "member-not-found";
        public const string NoInstance = "no-instance";
        public const string WrongType = "wrong-type";
        public const string Internal = "internal";
    }

    public enum CommandKind
    {
        Hello,
        Get,
        Set,
        Freeze,
        Unfreeze,
        /// <summary>Find values that look worth changing, for a draft mod file.</summary>
        Discover,
        Status,
        Unload,
    }

    public enum Scope
    {
        Static,
        All,
        LocalPlayer,
    }

    /// <summary>A value in the game: a class and a path from it.</summary>
    public sealed class Target
    {
        public Target(string className, string path, Scope scope, LocalCheck? localCheck = null)
        {
            ClassName = className;
            Path = path;
            Scope = scope;
            LocalCheck = localCheck;
        }

        public string ClassName { get; }
        public string Path { get; }
        public Scope Scope { get; }

        /// <summary>Only with <see cref="Scope.LocalPlayer"/>: picks the local player's instances.</summary>
        public LocalCheck? LocalCheck { get; }

        /// <summary>Text that is the same for the same target, so a freeze can be found again by its target.</summary>
        public string Key
        {
            get
            {
                string key = ClassName + "\n" + Path + "\n" + Scope;
                if (LocalCheck != null)
                {
                    key += "\n" + LocalCheck.Path + "\n" + JsonWriter.ValueText(LocalCheck.EqualsValue);
                }
                return key;
            }
        }

        public override string ToString() => ClassName + "." + Path;
    }

    /// <summary>
    /// The local player's instances are those where <see cref="Path"/>, read
    /// from the instance, equals <see cref="EqualsValue"/>.
    /// </summary>
    public sealed class LocalCheck
    {
        public LocalCheck(string path, object equalsValue)
        {
            Path = path;
            EqualsValue = equalsValue;
        }

        public string Path { get; }

        /// <summary>A bool, long or double.</summary>
        public object EqualsValue { get; }
    }

    /// <summary>A checked request from the app.</summary>
    public sealed class Request
    {
        public Request(long seq, CommandKind command, string? token, long protocol, Target? target)
        {
            Seq = seq;
            Command = command;
            Token = token;
            ProtocolVersion = protocol;
            Target = target;
        }

        public Request(long seq, CommandKind command, Target target, object value, bool keepEach = false, double refillBelow = 0)
            : this(seq, command, null, 0, target)
        {
            Value = value;
            KeepEach = keepEach;
            RefillBelow = refillBelow;
        }

        public long Seq { get; }
        public CommandKind Command { get; }
        /// <summary>Only for <see cref="CommandKind.Hello"/>.</summary>
        public string? Token { get; }
        /// <summary>Only for <see cref="CommandKind.Hello"/>.</summary>
        public long ProtocolVersion { get; }
        /// <summary>For <c>get</c>, <c>set</c>, <c>freeze</c> and <c>unfreeze</c>.</summary>
        public Target? Target { get; }
        /// <summary>For <c>set</c> and <c>freeze</c>: a bool, long or double.</summary>
        public object? Value { get; }
        /// <summary>For <c>freeze</c>: each instance keeps its own value from when the freeze starts.</summary>
        public bool KeepEach { get; }
        /// <summary>
        /// For <c>freeze</c>: a percent from 1 to 99, or 0. Above 0 the value
        /// moves as in the normal game and is filled back up only when it
        /// drops below this percent of the kept value.
        /// </summary>
        public double RefillBelow { get; }
    }

    /// <summary>A request that cannot be carried out, with the code to send back.</summary>
    public sealed class ProtocolException : Exception
    {
        public ProtocolException(string code, string message)
            : base(message)
        {
            Code = code;
        }

        public string Code { get; }
    }
}
