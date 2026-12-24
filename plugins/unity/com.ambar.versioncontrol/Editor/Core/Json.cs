// Ambar for Unity. MIT licence, see LICENSE.md.
//
// A small JSON reader. JsonUtility cannot represent what `ambar --json` prints (optional objects that
// are null, arrays of objects inside objects inside the envelope, unknown fields), so the package reads
// the output into a tree of JNode and maps it by hand. No Unity dependency: unit-testable anywhere.

using System;
using System.Collections.Generic;
using System.Globalization;
using System.Text;

namespace Ambar.Unity
{
    public sealed class JsonException : Exception
    {
        public JsonException(string message) : base(message) { }
    }

    /// <summary>A parsed JSON value. Missing keys and wrong types read as null/0/false/"", never throw.</summary>
    public sealed class JNode
    {
        public static readonly JNode Null = new JNode(null);

        /// <summary>null, bool, double, long, string, List&lt;JNode&gt; or Dictionary&lt;string, JNode&gt;.</summary>
        public readonly object Value;

        JNode(object value) { Value = value; }

        public bool IsNull => Value == null;
        public bool IsObject => Value is Dictionary<string, JNode>;
        public bool IsArray => Value is List<JNode>;
        public bool IsString => Value is string;

        public JNode this[string key]
        {
            get
            {
                if (Value is Dictionary<string, JNode> d && d.TryGetValue(key, out var v)) return v;
                return Null;
            }
        }

        public JNode this[int index]
        {
            get
            {
                if (Value is List<JNode> l && index >= 0 && index < l.Count) return l[index];
                return Null;
            }
        }

        public bool Has(string key) => Value is Dictionary<string, JNode> d && d.ContainsKey(key);

        public int Count
        {
            get
            {
                if (Value is List<JNode> l) return l.Count;
                if (Value is Dictionary<string, JNode> d) return d.Count;
                return 0;
            }
        }

        public IEnumerable<JNode> Items
        {
            get
            {
                if (Value is List<JNode> l)
                    foreach (var x in l) yield return x;
            }
        }

        public IEnumerable<KeyValuePair<string, JNode>> Fields
        {
            get
            {
                if (Value is Dictionary<string, JNode> d)
                    foreach (var x in d) yield return x;
            }
        }

        public string Str(string fallback = "")
        {
            switch (Value)
            {
                case string s: return s;
                case long l: return l.ToString(CultureInfo.InvariantCulture);
                case double d: return d.ToString(CultureInfo.InvariantCulture);
                case bool b: return b ? "true" : "false";
                default: return fallback;
            }
        }

        /// <summary>The string, or null when absent or JSON null.</summary>
        public string StrOrNull() => Value is string s ? s : null;

        public long Long(long fallback = 0)
        {
            switch (Value)
            {
                case long l: return l;
                case double d: return (long)d;
                case string s when long.TryParse(s, NumberStyles.Integer, CultureInfo.InvariantCulture, out var p): return p;
                default: return fallback;
            }
        }

        public bool Bool(bool fallback = false) => Value is bool b ? b : fallback;

        public List<string> StrList()
        {
            var r = new List<string>();
            foreach (var x in Items) if (x.Value is string s) r.Add(s);
            return r;
        }

        public override string ToString() => Json.Write(this);

        // ── construction (parser and writer only) ──
        internal static JNode Of(object v) => v == null ? Null : new JNode(v);
    }

    public static class Json
    {
        public static JNode Parse(string text)
        {
            if (text == null) throw new JsonException("No JSON text.");
            var p = new Parser(text);
            p.SkipWs();
            var v = p.ReadValue(0);
            p.SkipWs();
            if (!p.AtEnd) throw p.Error("Unexpected text after the JSON value");
            return v;
        }

        public static bool TryParse(string text, out JNode node)
        {
            try
            {
                node = Parse(text);
                return true;
            }
            catch (JsonException)
            {
                node = JNode.Null;
                return false;
            }
        }

        /// <summary>Compact JSON. Only for diagnostics and tests.</summary>
        public static string Write(JNode node)
        {
            var sb = new StringBuilder();
            WriteValue(sb, node);
            return sb.ToString();
        }

        public static string Quote(string s)
        {
            var sb = new StringBuilder(s.Length + 2);
            WriteString(sb, s);
            return sb.ToString();
        }

        static void WriteValue(StringBuilder sb, JNode n)
        {
            switch (n.Value)
            {
                case null: sb.Append("null"); break;
                case bool b: sb.Append(b ? "true" : "false"); break;
                case long l: sb.Append(l.ToString(CultureInfo.InvariantCulture)); break;
                case double d: sb.Append(d.ToString("R", CultureInfo.InvariantCulture)); break;
                case string s: WriteString(sb, s); break;
                case List<JNode> list:
                    sb.Append('[');
                    for (int i = 0; i < list.Count; i++)
                    {
                        if (i > 0) sb.Append(',');
                        WriteValue(sb, list[i]);
                    }
                    sb.Append(']');
                    break;
                case Dictionary<string, JNode> dict:
                    sb.Append('{');
                    bool first = true;
                    foreach (var kv in dict)
                    {
                        if (!first) sb.Append(',');
                        first = false;
                        WriteString(sb, kv.Key);
                        sb.Append(':');
                        WriteValue(sb, kv.Value);
                    }
                    sb.Append('}');
                    break;
            }
        }

        static void WriteString(StringBuilder sb, string s)
        {
            sb.Append('"');
            foreach (var c in s)
            {
                switch (c)
                {
                    case '"': sb.Append("\\\""); break;
                    case '\\': sb.Append("\\\\"); break;
                    case '\n': sb.Append("\\n"); break;
                    case '\r': sb.Append("\\r"); break;
                    case '\t': sb.Append("\\t"); break;
                    default:
                        if (c < 0x20) sb.Append("\\u").Append(((int)c).ToString("x4", CultureInfo.InvariantCulture));
                        else sb.Append(c);
                        break;
                }
            }
            sb.Append('"');
        }

        sealed class Parser
        {
            const int MaxDepth = 256;
            readonly string s;
            int i;

            public Parser(string text)
            {
                s = text;
                // Tolerate a UTF-8 BOM decoded as U+FEFF.
                if (s.Length > 0 && s[0] == '\uFEFF') i = 1;
            }

            public bool AtEnd => i >= s.Length;

            public JsonException Error(string what) => new JsonException($"{what} at character {i}.");

            public void SkipWs()
            {
                while (i < s.Length && (s[i] == ' ' || s[i] == '\t' || s[i] == '\n' || s[i] == '\r')) i++;
            }

            public JNode ReadValue(int depth)
            {
                if (depth > MaxDepth) throw Error("JSON nested too deeply");
                if (AtEnd) throw Error("Unexpected end of JSON");
                char c = s[i];
                switch (c)
                {
                    case '{': return ReadObject(depth);
                    case '[': return ReadArray(depth);
                    case '"': return JNode.Of(ReadString());
                    case 't': Expect("true"); return JNode.Of(true);
                    case 'f': Expect("false"); return JNode.Of(false);
                    case 'n': Expect("null"); return JNode.Null;
                    default:
                        if (c == '-' || (c >= '0' && c <= '9')) return ReadNumber();
                        throw Error($"Unexpected character '{c}'");
                }
            }

            void Expect(string word)
            {
                if (string.CompareOrdinal(s, i, word, 0, word.Length) != 0) throw Error($"Expected {word}");
                i += word.Length;
            }

            JNode ReadObject(int depth)
            {
                i++; // {
                var d = new Dictionary<string, JNode>(StringComparer.Ordinal);
                SkipWs();
                if (!AtEnd && s[i] == '}')
                {
                    i++;
                    return JNode.Of(d);
                }
                while (true)
                {
                    SkipWs();
                    if (AtEnd || s[i] != '"') throw Error("Expected a string key");
                    var key = ReadString();
                    SkipWs();
                    if (AtEnd || s[i] != ':') throw Error("Expected ':'");
                    i++;
                    SkipWs();
                    d[key] = ReadValue(depth + 1);
                    SkipWs();
                    if (AtEnd) throw Error("Unterminated object");
                    if (s[i] == ',') { i++; continue; }
                    if (s[i] == '}') { i++; return JNode.Of(d); }
                    throw Error("Expected ',' or '}'");
                }
            }

            JNode ReadArray(int depth)
            {
                i++; // [
                var l = new List<JNode>();
                SkipWs();
                if (!AtEnd && s[i] == ']')
                {
                    i++;
                    return JNode.Of(l);
                }
                while (true)
                {
                    SkipWs();
                    l.Add(ReadValue(depth + 1));
                    SkipWs();
                    if (AtEnd) throw Error("Unterminated array");
                    if (s[i] == ',') { i++; continue; }
                    if (s[i] == ']') { i++; return JNode.Of(l); }
                    throw Error("Expected ',' or ']'");
                }
            }

            string ReadString()
            {
                i++; // opening quote
                StringBuilder sb = null;
                int start = i;
                while (true)
                {
                    if (AtEnd) throw Error("Unterminated string");
                    char c = s[i];
                    if (c == '"')
                    {
                        string result = sb == null ? s.Substring(start, i - start) : sb.Append(s, start, i - start).ToString();
                        i++;
                        return result;
                    }
                    if (c == '\\')
                    {
                        if (sb == null) sb = new StringBuilder();
                        sb.Append(s, start, i - start);
                        i++;
                        if (AtEnd) throw Error("Unterminated escape");
                        char e = s[i++];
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
                                if (i + 4 > s.Length) throw Error("Short \\u escape");
                                if (!int.TryParse(s.Substring(i, 4), NumberStyles.HexNumber, CultureInfo.InvariantCulture, out var code))
                                    throw Error("Bad \\u escape");
                                sb.Append((char)code); // surrogate pairs arrive as two escapes and recombine
                                i += 4;
                                break;
                            default: throw Error($"Bad escape '\\{e}'");
                        }
                        start = i;
                        continue;
                    }
                    if (c < 0x20) throw Error("Control character in string");
                    i++;
                }
            }

            JNode ReadNumber()
            {
                int start = i;
                if (s[i] == '-') i++;
                while (i < s.Length && char.IsDigit(s[i])) i++;
                bool isFloat = false;
                if (i < s.Length && s[i] == '.')
                {
                    isFloat = true;
                    i++;
                    while (i < s.Length && char.IsDigit(s[i])) i++;
                }
                if (i < s.Length && (s[i] == 'e' || s[i] == 'E'))
                {
                    isFloat = true;
                    i++;
                    if (i < s.Length && (s[i] == '+' || s[i] == '-')) i++;
                    while (i < s.Length && char.IsDigit(s[i])) i++;
                }
                var text = s.Substring(start, i - start);
                if (!isFloat && long.TryParse(text, NumberStyles.AllowLeadingSign, CultureInfo.InvariantCulture, out var l))
                    return JNode.Of(l);
                if (double.TryParse(text, NumberStyles.Float, CultureInfo.InvariantCulture, out var d))
                    return JNode.Of(d);
                throw Error($"Bad number '{text}'");
            }
        }
    }
}
