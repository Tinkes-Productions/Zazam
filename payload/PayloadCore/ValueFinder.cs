using System;
using System.Collections;
using System.Collections.Generic;
using System.Diagnostics;
using System.Linq;
using System.Reflection;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// A value in the game that looks like one a player would want to change,
    /// found by <see cref="ValueFinder"/>.
    /// </summary>
    public sealed class FoundValue
    {
        public FoundValue(string className, string path, Scope scope, NameMatch match, string valueType, object? value, int count,
            string? label = null)
        {
            Label = label;
            ClassName = className;
            Path = path;
            Scope = scope;
            Kind = match.Kind;
            Score = match.Score;
            IsMax = match.IsMax;
            ValueType = valueType;
            Value = value;
            Count = count;
        }

        /// <summary>As a mod file names it: the short name when that is enough.</summary>
        public string ClassName { get; }
        public string Path { get; }
        /// <summary><see cref="Scope.All"/> or <see cref="Scope.Static"/>.</summary>
        public Scope Scope { get; }
        public string Kind { get; }
        public int Score { get; }
        public bool IsMax { get; }
        /// <summary><c>bool</c>, <c>int</c> or <c>float</c>, as in a mod file.</summary>
        public string ValueType { get; }
        /// <summary>The value right now (the first instance's): bool, long, float or double. Null if it could not be read.</summary>
        public object? Value { get; }
        /// <summary>How many live instances have it; 1 for a static value.</summary>
        public int Count { get; }

        /// <summary>A readable name for a value its path names by a number: <c>Nuka</c> for <c>m_Resources[0]</c>.</summary>
        public string? Label { get; }

        public string Key => ClassName + "\n" + Path + "\n" + Scope;
    }

    /// <summary>
    /// Looks through the game's own classes for values a player would want to
    /// change (health, money, stamina, ammo, speed...) by their names and
    /// types, so a new game can get cheats without anyone writing a mod file
    /// by hand first. Knows nothing about any one game.
    /// </summary>
    /// <remarks>
    /// Only reads. The values it finds are the same <c>class</c> and
    /// <c>path</c> a mod file uses, so the app can turn them into a mod file
    /// that people can check, change and share.
    /// </remarks>
    public sealed class ValueFinder
    {
        public const int MaxResults = 150;
        /// <summary>Classes whose instances are listed at most: listing is the slow part.</summary>
        public const int MaxClassesToList = 300;
        private const int MaxDictionaryKeys = 64;
        /// <summary>How deep plain objects are walked: Fallout Shelter keeps caps in Vault.m_storage.m_resources.m_nuka.</summary>
        private const int MaxDepth = 2;
        /// <summary>The longest class name a mod file takes.</summary>
        private const int MaxClassName = 200;
        private static readonly TimeSpan TimeLimit = TimeSpan.FromSeconds(4);

        private const BindingFlags Declared = BindingFlags.Public | BindingFlags.NonPublic | BindingFlags.DeclaredOnly;

        /// <summary>
        /// Assemblies that are the engine, .NET, mod loaders or common
        /// libraries, never the game's own code. Matched by name prefix.
        /// </summary>
        private static readonly string[] NotGamePrefixes =
        {
            "mscorlib", "netstandard", "System", "Microsoft.", "Mono.", "Unity.", "UnityEngine", "UnityEditor",
            "BepInEx", "0Harmony", "HarmonyX", "MonoMod", "Il2Cpp", "Zazam.MonoPayload", "Zazam.Il2CppPayload",
            "Zazam.PayloadCore,", "Newtonsoft", "DOTween", "DemiLib", "Sirenix", "Steamworks", "Facepunch",
            "com.rlabrecque", "Rewired", "FMOD", "TextMeshPro", "Cinemachine", "AsmResolver", "Iced", "Cpp2IL",
            "LibCpp2IL", "SemanticVersioning", "StableNameDotNet", "Disarm", "WasmDisassembler", "Gee.External",
            "Anonymously Hosted", "xunit", "testhost", "Photon", "Mirror", "Fusion", "Discord", "Assembly-CSharp-Editor",
            // Libraries of games on plain .NET (read by zazam-clr).
            "FNA", "MonoGame", "SharpDX", "Lidgren", "protobuf-net", "ProtoBuf", "GalaxyCSharp", "NLog", "log4net",
            "ICSharpCode", "Ionic", "EOSSDK", "Epic.OnlineServices", "SkiaSharp", "Avalonia", "zazam-clr",
        };

        private readonly TypeLookup _types;
        private readonly IGameWorld _world;

        public ValueFinder(TypeLookup types, IGameWorld world)
        {
            _types = types;
            _world = world;
        }

        /// <summary>True for an assembly that can hold the game's own classes.</summary>
        public static bool IsGameAssembly(Assembly assembly)
        {
            if (assembly.IsDynamic)
            {
                return false;
            }
            return IsGameAssemblyName(assembly.GetName().Name ?? "");
        }

        /// <summary>True for an assembly name (without <c>.dll</c>) that can hold the game's own classes.</summary>
        public static bool IsGameAssemblyName(string name)
        {
            if (name.Length == 0)
            {
                return false;
            }
            string withComma = name + ",";
            foreach (string prefix in NotGamePrefixes)
            {
                if (prefix.EndsWith(",", StringComparison.Ordinal)
                    ? withComma == prefix
                    : name.StartsWith(prefix, StringComparison.OrdinalIgnoreCase))
                {
                    return false;
                }
            }
            return true;
        }

        /// <summary>
        /// The likely values, best first. Never throws for one bad class or
        /// member: those are skipped.
        /// </summary>
        public IReadOnlyList<FoundValue> Find()
        {
            var clock = Stopwatch.StartNew();
            var found = new Dictionary<string, FoundValue>(StringComparer.Ordinal);
            var toList = new List<KeyValuePair<int, Type>>();

            foreach (Type type in GameTypes())
            {
                try
                {
                    var context = new List<string> { ContextName(type) };
                    if (type.DeclaringType != null)
                    {
                        context.Add(type.DeclaringType.Name);
                    }
                    FindStatic(type, context, found);
                    if (!type.IsAbstract && _world.CanListInstances(type))
                    {
                        int promise = Promise(type, context);
                        if (promise > 0)
                        {
                            toList.Add(new KeyValuePair<int, Type>(promise, type));
                        }
                    }
                }
                catch (Exception)
                {
                    // A class that cannot be looked at (missing references, say).
                }
            }

            foreach (var entry in toList.OrderByDescending(e => e.Key).Take(MaxClassesToList))
            {
                if (clock.Elapsed > TimeLimit)
                {
                    break;
                }
                Type type = entry.Value;
                try
                {
                    IReadOnlyList<object> instances = _world.FindInstances(type);
                    if (instances.Count == 0)
                    {
                        continue;
                    }
                    object first = _world.AsActualType(instances[0]);
                    var context = new List<string> { ContextName(type) };
                    FindIn(type, first, ClassName(type), "", context, Scope.All, instances.Count, 0, found);
                }
                catch (Exception)
                {
                    // Listing failed for this class; the rest still count.
                }
            }

            return found.Values
                .OrderByDescending(f => f.Score)
                .ThenBy(f => f.IsMax)
                .ThenBy(f => f.ClassName, StringComparer.Ordinal)
                .ThenBy(f => f.Path, StringComparer.Ordinal)
                .Take(MaxResults)
                .ToList();
        }

        private IEnumerable<Type> GameTypes()
        {
            IReadOnlyList<Assembly> assemblies;
            try
            {
                assemblies = _types.Assemblies();
            }
            catch (Exception)
            {
                yield break;
            }
            foreach (Assembly assembly in assemblies)
            {
                if (!IsGameAssembly(assembly))
                {
                    continue;
                }
                foreach (Type type in TypeLookup.LoadableTypes(assembly))
                {
                    if (type.IsGenericTypeDefinition || type.ContainsGenericParameters || type.IsInterface || type.IsEnum
                        || type.Name.IndexOf('<') >= 0 || type.Name.IndexOf('`') >= 0 || !IsIdentifier(type.Name))
                    {
                        continue;
                    }
                    yield return type;
                }
            }
        }

        /// <summary>
        /// Static values (<c>GameManager.money</c>), and the values of a plain
        /// class's singleton (<c>Economy.Instance.gold</c>). A Unity class's
        /// singleton is left out: its instances are listed anyway.
        /// </summary>
        private void FindStatic(Type type, List<string> context, Dictionary<string, FoundValue> found)
        {
            bool listable = _world.CanListInstances(type);
            foreach (MemberInfo member in Members(type, BindingFlags.Static))
            {
                Type memberType = MemberType(member);
                if (ScalarName(memberType) != null)
                {
                    NameMatch? match = ValueNames.Classify(member.Name, context, memberType == typeof(bool));
                    if (match == null)
                    {
                        continue;
                    }
                    if (TryRead(member, null, out object? value))
                    {
                        Add(found, new FoundValue(ClassName(type), PathName(member), Scope.Static, match, ScalarName(memberType)!, Wire(value), 1));
                    }
                }
                else if (!listable && memberType == type && member.DeclaringType == type)
                {
                    if (TryRead(member, null, out object? instance) && instance != null && !_world.IsDestroyed(instance))
                    {
                        FindIn(type, _world.AsActualType(instance), ClassName(type), PathName(member) + ".", context, Scope.Static, 1, 0, found);
                    }
                }
            }
        }

        /// <summary>
        /// How much a class is worth listing: its best value's score, or a
        /// little for a player-like class that keeps its values in a nested
        /// object or dictionary. Zero when it has nothing.
        /// </summary>
        private static int Promise(Type type, List<string> context)
        {
            int best = 0;
            bool hasHolder = false;
            bool holdsStore = false;
            foreach (MemberInfo member in Members(type, BindingFlags.Instance))
            {
                Type memberType = MemberType(member);
                if (ScalarName(memberType) != null)
                {
                    NameMatch? match = ValueNames.Classify(member.Name, context, memberType == typeof(bool));
                    if (match != null)
                    {
                        best = Math.Max(best, match.Score);
                    }
                }
                else if (IsHolder(memberType) || IsDictionary(memberType))
                {
                    hasHolder = true;
                    holdsStore |= ValueNames.IsStore(new[] { member.Name, memberType.Name });
                }
            }
            // The vault's storage (Vault.m_storage) has the resources.
            if (best == 0 && hasHolder && (holdsStore || ValueNames.ContextScore(context) > 0))
            {
                best = 1;
            }
            return best;
        }

        /// <summary>The values in one object, and up to MaxDepth levels into the plain objects and dictionaries it holds.</summary>
        private void FindIn(Type type, object owner, string className, string prefix, List<string> context, Scope scope, int count, int depth,
            Dictionary<string, FoundValue> found)
        {
            Type actual = owner.GetType();
            Type walk = type.IsAssignableFrom(actual) ? actual : type;
            Type? index = EnumIndex(walk);
            HashSet<string>? mirrored = index == null ? null : PlainNames(Enum.GetNames(index));
            foreach (MemberInfo member in Members(walk, BindingFlags.Instance))
            {
                try
                {
                    Type memberType = MemberType(member);
                    string? scalar = ScalarName(memberType);
                    if (scalar != null && mirrored != null && mirrored.Contains(PlainName(member.Name)))
                    {
                        // m_food beside m_Resources[EResource.Food]: the
                        // table is what the game uses, the field a copy.
                        continue;
                    }
                    if (index != null && memberType.IsArray && memberType.GetArrayRank() == 1
                        && ScalarName(memberType.GetElementType()!) is string element)
                    {
                        if (TryRead(member, owner, out object? table) && table is Array values)
                        {
                            var tableContext = new List<string>(context) { member.Name };
                            FindInTable(values, index, element, className, prefix + PathName(member), tableContext, scope, count, found);
                        }
                        continue;
                    }
                    if (scalar != null)
                    {
                        NameMatch? match = ValueNames.Classify(member.Name, context, memberType == typeof(bool));
                        if (match != null && TryRead(member, owner, out object? value))
                        {
                            Add(found, new FoundValue(className, prefix + PathName(member), scope, match, scalar, Wire(value), count));
                        }
                    }
                    else if (depth < MaxDepth && IsDictionary(memberType))
                    {
                        if (TryRead(member, owner, out object? dictionary) && dictionary is IDictionary map)
                        {
                            var keyContext = new List<string>(context) { member.Name };
                            FindInDictionary(map, className, prefix + PathName(member), keyContext, scope, count, found);
                        }
                    }
                    else if (depth < MaxDepth && IsHolder(memberType) && !_world.CanListInstances(memberType))
                    {
                        if (TryRead(member, owner, out object? held) && held != null && !_world.IsDestroyed(held))
                        {
                            var heldContext = new List<string>(context) { member.Name, memberType.Name };
                            FindIn(memberType, _world.AsActualType(held), className, prefix + PathName(member) + ".", heldContext, scope, count, depth + 1, found);
                        }
                    }
                }
                catch (Exception)
                {
                    // One member that cannot be read does not stop the rest.
                }
            }
        }

        /// <summary>
        /// The enum a class is indexed by, like Fallout Shelter's
        /// <c>GameResources[EResource]</c>: its number tables then hold one
        /// value for each of the enum's names.
        /// </summary>
        private static Type? EnumIndex(Type type)
        {
            try
            {
                foreach (PropertyInfo property in type.GetProperties(BindingFlags.Instance | BindingFlags.Public | BindingFlags.NonPublic))
                {
                    ParameterInfo[] parameters = property.GetIndexParameters();
                    if (parameters.Length == 1 && parameters[0].ParameterType.IsEnum)
                    {
                        return parameters[0].ParameterType;
                    }
                }
            }
            catch (Exception)
            {
                // A class that cannot be looked at has no index.
            }
            return null;
        }

        /// <summary><c>m_Resources[0]</c> is <c>Nuka</c>, the enum's name for 0.</summary>
        private static void FindInTable(Array values, Type index, string element, string className, string path,
            List<string> context, Scope scope, int count, Dictionary<string, FoundValue> found)
        {
            for (int i = 0; i < values.Length && i < MaxDictionaryKeys; i++)
            {
                string? name = Enum.GetName(index, Enum.ToObject(index, i));
                if (name == null || !IsIdentifier(name))
                {
                    continue;
                }
                NameMatch? match = ValueNames.Classify(name, context, element == "bool");
                if (match != null)
                {
                    Add(found, new FoundValue(className, path + "[" + i + "]", scope, match, element, Wire(values.GetValue(i)), count, name));
                }
            }
        }

        /// <summary>m_food, _food and Food are the same name.</summary>
        private static string PlainName(string name)
        {
            if (name.StartsWith("m_", StringComparison.Ordinal))
            {
                name = name.Substring(2);
            }
            return name.TrimStart('_').ToLowerInvariant();
        }

        private static HashSet<string> PlainNames(IEnumerable<string> names)
        {
            var set = new HashSet<string>(StringComparer.Ordinal);
            foreach (string name in names)
            {
                set.Add(PlainName(name));
            }
            return set;
        }

        /// <summary>Keys of a <c>Dictionary&lt;string, number&gt;</c>, like R.E.P.O.'s <c>runStats[currency]</c>.</summary>
        private static void FindInDictionary(IDictionary map, string className, string path, List<string> context, Scope scope, int count,
            Dictionary<string, FoundValue> found)
        {
            int seen = 0;
            foreach (DictionaryEntry entry in map)
            {
                if (++seen > MaxDictionaryKeys)
                {
                    break;
                }
                if (!(entry.Key is string key) || !IsPlainKey(key) || entry.Value == null)
                {
                    continue;
                }
                string? scalar = ScalarName(entry.Value.GetType());
                if (scalar == null)
                {
                    continue;
                }
                NameMatch? match = ValueNames.Classify(key, context, entry.Value is bool);
                if (match != null)
                {
                    Add(found, new FoundValue(className, path + "[" + key + "]", scope, match, scalar, Wire(entry.Value), count));
                }
            }
        }

        private static void Add(Dictionary<string, FoundValue> found, FoundValue value)
        {
            if (value.ClassName.Length > MaxClassName || value.Path.Length > Protocol.MaxNameLength)
            {
                return;
            }
            if (!found.TryGetValue(value.Key, out FoundValue? old) || old.Score < value.Score)
            {
                found[value.Key] = value;
            }
        }

        /// <summary>
        /// Fields and writable properties declared by the game's own classes,
        /// from the class up to the first engine class (MonoBehaviour's
        /// <c>enabled</c> is not a game value).
        /// </summary>
        private static IEnumerable<MemberInfo> Members(Type type, BindingFlags kind)
        {
            var seen = new HashSet<string>(StringComparer.Ordinal);
            for (Type? t = type; t != null && IsGameAssembly(t.Assembly); t = t.BaseType)
            {
                FieldInfo[] fields;
                PropertyInfo[] properties;
                try
                {
                    fields = t.GetFields(Declared | kind);
                    properties = t.GetProperties(Declared | kind);
                }
                catch (Exception)
                {
                    continue;
                }
                foreach (FieldInfo field in fields)
                {
                    // Constants and readonly numbers never change, but a
                    // readonly field that holds an object still has values
                    // that change inside it (readonly PlayerStats stats).
                    // Backing fields are reached through their property.
                    if (field.IsLiteral || (field.IsInitOnly && field.FieldType.IsValueType) || !IsIdentifier(field.Name)
                        || !seen.Add(field.Name))
                    {
                        continue;
                    }
                    yield return field;
                }
                foreach (PropertyInfo property in properties)
                {
                    if (!property.CanRead || !property.CanWrite || property.GetIndexParameters().Length > 0
                        || property.GetGetMethod(true) == null || property.GetSetMethod(true) == null
                        || !IsIdentifier(property.Name) || !seen.Add(property.Name))
                    {
                        continue;
                    }
                    yield return property;
                }
            }
        }

        private static Type MemberType(MemberInfo member) =>
            member is FieldInfo f ? f.FieldType : ((PropertyInfo)member).PropertyType;

        private static string PathName(MemberInfo member) => member.Name;

        /// <summary>
        /// The class's name with its namespace (Game.UI.HealthBar): a namespace
        /// only ever counts against a class (see <see cref="ValueNames"/>).
        /// </summary>
        private static string ContextName(Type type) =>
            string.IsNullOrEmpty(type.Namespace) ? type.Name : type.Namespace + "." + type.Name;

        /// <summary><c>bool</c>, <c>int</c> or <c>float</c> for a type Zazam can read and write, otherwise null.</summary>
        public static string? ScalarName(Type type)
        {
            if (type.IsEnum)
            {
                return null;
            }
            if (type == typeof(bool))
            {
                return "bool";
            }
            if (type == typeof(float) || type == typeof(double))
            {
                return "float";
            }
            if (type == typeof(int) || type == typeof(long) || type == typeof(short) || type == typeof(byte)
                || type == typeof(uint) || type == typeof(ushort) || type == typeof(sbyte) || type == typeof(ulong))
            {
                return "int";
            }
            return null;
        }

        /// <summary>A plain class or struct of the game's own, like <c>PlayerStats</c>, that can hold values.</summary>
        private static bool IsHolder(Type type)
        {
            return !type.IsPrimitive && !type.IsEnum && !type.IsArray && !type.IsPointer && type != typeof(string)
                && !type.IsGenericType && !typeof(IEnumerable).IsAssignableFrom(type) && !typeof(Delegate).IsAssignableFrom(type)
                && IsGameAssembly(type.Assembly);
        }

        private static bool IsDictionary(Type type) => typeof(IDictionary).IsAssignableFrom(type);

        private bool TryRead(MemberInfo member, object? owner, out object? value)
        {
            try
            {
                value = member is FieldInfo field ? field.GetValue(owner) : ((PropertyInfo)member).GetValue(owner, null);
                return value == null || !_world.IsDestroyed(value);
            }
            catch (Exception)
            {
                value = null;
                return false;
            }
        }

        /// <summary>A value as the protocol sends it, or null for one it cannot (NaN, say).</summary>
        private static object? Wire(object? value)
        {
            switch (value)
            {
                case bool b:
                    return b;
                case float f:
                    return float.IsNaN(f) || float.IsInfinity(f) ? null : (object)f;
                case double d:
                    return double.IsNaN(d) || double.IsInfinity(d) ? null : (object)d;
                case ulong u:
                    return u <= long.MaxValue ? (object)(long)u : null;
                case null:
                    return null;
            }
            try
            {
                return Convert.ToInt64(value, System.Globalization.CultureInfo.InvariantCulture);
            }
            catch (Exception)
            {
                return null;
            }
        }

        /// <summary>The short name when the lookup finds this class by it, otherwise the full name.</summary>
        private string ClassName(Type type)
        {
            try
            {
                if (_types.Find(type.Name) == type)
                {
                    return type.Name;
                }
            }
            catch (ProtocolException)
            {
            }
            return (type.FullName ?? type.Name).Replace('+', '.');
        }

        private static bool IsIdentifier(string name)
        {
            if (name.Length == 0 || !(char.IsLetter(name[0]) || name[0] == '_'))
            {
                return false;
            }
            foreach (char c in name)
            {
                if (!(char.IsLetterOrDigit(c) || c == '_'))
                {
                    return false;
                }
            }
            return true;
        }

        /// <summary>A key a path can name without quotes.</summary>
        private static bool IsPlainKey(string key)
        {
            if (key.Length == 0 || key.Length > 64)
            {
                return false;
            }
            foreach (char c in key)
            {
                bool ok = (c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z') || (c >= '0' && c <= '9') || c == '_' || c == '-';
                if (!ok)
                {
                    return false;
                }
            }
            return true;
        }
    }
}
