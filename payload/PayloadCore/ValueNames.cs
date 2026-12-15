using System;
using System.Collections.Generic;
using System.Text;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// What a field's name says about it. Works on names only, so it is the
    /// same in every game: <c>currentHealth</c>, <c>m_Health</c>, <c>HP</c>
    /// and <c>&lt;Health&gt;k__BackingField</c> are all health.
    /// </summary>
    public static class ValueNames
    {
        // The kinds, words and scores are in ValueKinds.g.cs, made from the
        // app's crates/core/data/value-kinds.json, so the plugin and the app
        // (Unreal games) find the same values.
        private static KindRule[] Kinds => ValueKinds.Kinds;
        private static Dictionary<string, int> MemberPenalty => ValueKinds.MemberPenalty;
        private static Dictionary<string, int> ClassBonus => ValueKinds.ClassBonus;
        private static Dictionary<string, int> ClassPenalty => ValueKinds.ClassPenalty;
        private static HashSet<string> MaxWords => ValueKinds.MaxWords;
        private static HashSet<string> CurrentWords => ValueKinds.CurrentWords;
        private static HashSet<string> SwitchWords => ValueKinds.SwitchWords;
        private static HashSet<string> NotSwitchWords => ValueKinds.NotSwitchWords;

        /// <summary>The smallest score a value needs to be suggested.</summary>
        public const int MinScore = ValueKinds.MinScore;

        /// <summary>
        /// The kind of value a member name stands for and how good a
        /// candidate it is, or null if the name says nothing useful.
        /// </summary>
        /// <param name="memberName">The field, property or dictionary key, like <c>m_CurrentHealth</c>.</param>
        /// <param name="context">Class names and the members leading to this one, like <c>PlayerController</c> and <c>stats</c>.</param>
        /// <param name="isBool">The value is true or false.</param>
        public static NameMatch? Classify(string memberName, IEnumerable<string> context, bool isBool)
        {
            memberName = StructMemberName(memberName);
            if (IsConstant(memberName) || IsGenerated(memberName))
            {
                return null;
            }
            List<string> words = Words(memberName);
            if (words.Count == 0)
            {
                return null;
            }
            bool store;
            switch (StoreAround(context))
            {
                case Store.Kept:
                    store = !isBool;
                    break;
                case Store.Other:
                    // Limits, start values or a bonus of each resource: not cheats.
                    return null;
                default:
                    store = false;
                    break;
            }
            KindRule? kind = FindKind(words);
            if (kind != null && store && kind.Group != "money")
            {
                // Food, water or energy kept in a store are amounts of a
                // resource, not the player's hunger or stamina.
                kind = KindNamed("resources");
            }
            else if (kind == null && store && words.Count <= 3)
            {
                // Whatever a store's plain members are called, they are its
                // amounts: Fallout Shelter keeps caps as Nuka beside Food.
                kind = KindNamed("resources");
            }
            if (kind == null)
            {
                return null;
            }
            if (CountsKindsOfItsClass(words, context))
            {
                return null;
            }
            bool isSwitch = false;
            if (isBool)
            {
                // A bool is a switch: godMode, or infiniteAmmo. Not isHealthLow
                // or isReloading.
                bool state = NotSwitchWords.Contains(words[0]);
                isSwitch = kind.SwitchOnly || (!state && words.Exists(SwitchWords.Contains));
                if (!isSwitch)
                {
                    return null;
                }
            }
            else if (kind.SwitchOnly)
            {
                return null;
            }

            int score = kind.Score;
            bool isMax = false;
            foreach (string word in words)
            {
                if (MemberPenalty.TryGetValue(word, out int penalty) && !kind.Keep.Contains(word))
                {
                    score -= penalty;
                }
                if (MaxWords.Contains(word))
                {
                    isMax = true;
                }
                if (CurrentWords.Contains(word))
                {
                    score += 2;
                }
            }
            for (int i = 0; i + 1 < words.Count; i++)
            {
                if (MemberPenalty.TryGetValue(words[i] + words[i + 1], out int pairPenalty))
                {
                    score -= pairPenalty;
                }
            }
            if (isMax)
            {
                score -= 3;
            }

            // A speed is only the player's when the names around it say so:
            // not an AI's navigation speed or a door's.
            int around = ContextScore(context);
            if (kind.Group == "movement" && around <= 0)
            {
                return null;
            }
            // The world's time, weather or spawns are not kept on the player.
            if (kind.Group == "world" && kind.Name != "gravity" && OnThePlayer(context))
            {
                return null;
            }
            score += around;
            if (score < MinScore)
            {
                return null;
            }
            return new NameMatch(isSwitch && !kind.SwitchOnly ? "switch-" + kind.Name : kind.Name, score, isMax);
        }

        /// <summary>
        /// <c>DARKENING_SPEED</c>, <c>LOW_HEALTH_THRESHOLD</c>: capital words
        /// joined by <c>_</c> name a constant of the game's code, not a value.
        /// <c>HP</c> alone is a value.
        /// </summary>
        /// <summary>
        /// A blueprint struct's member is stored as AvailableEnergy_2_C5BC05CA…
        /// (name, number, 32-digit id): its name is AvailableEnergy. Other names
        /// come back as they are.
        /// </summary>
        public static string StructMemberName(string memberName)
        {
            int idAt = memberName.LastIndexOf('_');
            if (idAt <= 0 || memberName.Length - idAt - 1 != 32 || !IsHex(memberName.Substring(idAt + 1)))
            {
                return memberName;
            }
            int numberAt = memberName.LastIndexOf('_', idAt - 1);
            if (numberAt <= 0 || numberAt + 1 == idAt)
            {
                return memberName;
            }
            for (int i = numberAt + 1; i < idAt; i++)
            {
                if (memberName[i] < '0' || memberName[i] > '9')
                {
                    return memberName;
                }
            }
            return memberName.Substring(0, numberAt);
        }

        private static bool IsHex(string text)
        {
            foreach (char c in text)
            {
                if (!Uri.IsHexDigit(c))
                {
                    return false;
                }
            }
            return true;
        }

        private static bool IsGenerated(string memberName)
        {
            // ShieldRegenTimeline_Pitch_4F1C...: a name the engine made, ending
            // in a 32-digit id, belongs to an animation track, not a value.
            foreach (string part in memberName.Split('_'))
            {
                if (part.Length == 32 && IsHex(part))
                {
                    return true;
                }
            }
            return false;
        }

        private static bool IsConstant(string memberName)
        {
            string name = memberName.Trim('_');
            bool capital = false;
            foreach (char c in name)
            {
                if (char.IsLower(c))
                {
                    return false;
                }
                capital |= c >= 'A' && c <= 'Z';
            }
            return capital && name.IndexOf('_') >= 0;
        }

        /// <summary>
        /// How much the names around a value (its class, the fields leading to
        /// it) say it is the player's: positive for <c>PlayerStats</c>,
        /// negative for <c>EnemyHealth</c> or <c>HealthBarUI</c>.
        /// </summary>
        public static int ContextScore(IEnumerable<string> context)
        {
            int bonus = 0;
            int malus = 0;
            foreach (string part in context)
            {
                // snow.player.EquipSkillParameter: a namespace can say what a
                // class is not (app.gui), but only the class's own name says it
                // is the player's. A script path (res://player/hp.gd) is read whole.
                SplitNamespace(part, out string space, out string name);
                foreach (string word in WordsAndPairs(space))
                {
                    if (ClassPenalty.TryGetValue(word, out int p))
                    {
                        malus = Math.Max(malus, p);
                    }
                }
                foreach (string word in WordsAndPairs(name))
                {
                    if (ClassBonus.TryGetValue(word, out int b))
                    {
                        bonus = Math.Max(bonus, b);
                    }
                    if (ClassPenalty.TryGetValue(word, out int p))
                    {
                        malus = Math.Max(malus, p);
                    }
                }
            }
            return bonus - malus;
        }

        /// <summary>Words that name a store of the game's resources: GameResources, m_storage, Stockpile.</summary>
        private static readonly string[] StoreWords = { "resources", "storage", "stockpile", "stock", "supplies" };
        /// <summary>A store held under one of these words is not what the player has.</summary>
        private static readonly string[] NotTheStore = { "bonus", "delta", "base", "change" };

        private enum Store { None, Kept, Other }

        /// <summary>
        /// Kept: the value is in what a store of resources holds now, like
        /// Fallout Shelter's Vault.m_storage.m_resources. Other: the same
        /// table used for its limits (m_maxResources), start values, a bonus
        /// or the last change.
        /// </summary>
        private static Store StoreAround(IEnumerable<string> context)
        {
            bool store = false;
            bool other = false;
            foreach (string part in context)
            {
                SplitNamespace(part, out _, out string name);
                foreach (string word in Words(name))
                {
                    store |= Array.IndexOf(StoreWords, word) >= 0;
                    other |= Array.IndexOf(NotTheStore, word) >= 0 || MaxWords.Contains(word) || MemberPenalty.ContainsKey(word);
                }
            }
            return !store ? Store.None : other ? Store.Other : Store.Kept;
        }

        /// <summary>The names hold what a store of resources keeps now: m_storage, VaultStorage.</summary>
        public static bool IsStore(IEnumerable<string> names) => StoreAround(names) == Store.Kept;

        private static KindRule? KindNamed(string name) => Array.Find(Kinds, k => k.Name == name);

        /// <summary>
        /// GameResources.s_numResources is how many kinds of resource the game
        /// has, the length of its resource table: a "num" member named after
        /// its own class. Changing it crashed Fallout Shelter.
        /// </summary>
        private static bool CountsKindsOfItsClass(List<string> words, IEnumerable<string> context)
        {
            if (!words.Contains("num"))
            {
                return false;
            }
            foreach (string part in context)
            {
                SplitNamespace(part, out _, out string name);
                List<string> classWords = Words(name);
                foreach (string word in words)
                {
                    if (word != "num" && word.Length > 2 && classWords.Contains(word))
                    {
                        return true;
                    }
                }
            }
            return false;
        }

        /// <summary>
        /// The names around a value say it belongs to the player's character:
        /// PlayerCharacter, HeroStats. A world value (time of day, weather)
        /// found there is something else, like a play timer.
        /// </summary>
        private static bool OnThePlayer(IEnumerable<string> context)
        {
            foreach (string part in context)
            {
                SplitNamespace(part, out _, out string name);
                foreach (string word in Words(name))
                {
                    if (ClassBonus.TryGetValue(word, out int b) && b >= 6)
                    {
                        return true;
                    }
                }
            }
            return false;
        }

        /// <summary>
        /// snow.player.Hud is the namespace snow.player and the class Hud. The
        /// dots of a script path (res://hud.gd) or of a generic's argument
        /// (List&lt;app.Item&gt;) part nothing.
        /// </summary>
        public static void SplitNamespace(string part, out string space, out string name)
        {
            int generic = part.IndexOf('<');
            int end = generic >= 0 ? generic - 1 : part.Length - 1;
            int dot = end < 0 || part.IndexOf('/') >= 0 ? -1 : part.LastIndexOf('.', end);
            space = dot >= 0 ? part.Substring(0, dot) : "";
            name = dot >= 0 ? part.Substring(dot + 1) : part;
        }

        /// <summary>The words of a name, then each two in a row read as one: UserData is "userdata".</summary>
        private static List<string> WordsAndPairs(string text)
        {
            List<string> split = Words(text);
            var all = new List<string>(split);
            for (int i = 0; i + 1 < split.Count; i++)
            {
                all.Add(split[i] + split[i + 1]);
            }
            return all;
        }

        private static KindRule? FindKind(List<string> words)
        {
            // Phrases first: MaxWalkSpeedCrouched is crouch speed, not walk speed.
            foreach (var (phrase, rule) in Phrases.Value)
            {
                bool glued = phrase.Length > 1 && GluedIn(words, string.Concat(phrase));
                if (glued || InARow(words, phrase))
                {
                    return rule;
                }
            }
            foreach (KindRule rule in Kinds)
            {
                foreach (string word in words)
                {
                    if (rule.Words.Contains(word))
                    {
                        return rule;
                    }
                }
            }
            // A kind's word written in parts (HitPoint is "hitpoint") or inside a
            // name written in lower case ("currenthealth").
            foreach (KindRule rule in Kinds)
            {
                foreach (string word in rule.Words)
                {
                    if (GluedIn(words, word))
                    {
                        return rule;
                    }
                }
            }
            return null;
        }

        /// <summary>
        /// <paramref name="text"/> is in the name as whole words written together
        /// (Hit, Point is "hitpoint"), inside a name of one lower-case word
        /// ("currenthealth"), or at the start of a word ("healthpoints"). Never
        /// across a word's edge: PreLoading is not "reloading".
        /// </summary>
        private static bool GluedIn(List<string> words, string text)
        {
            if (text.Length >= 5)
            {
                // A name in one lower-case word may hold the text anywhere
                // ("currenthealth"); a word of a longer name only at its start
                // ("healthpoints"), so that PreloadTimer is not "reload".
                foreach (string w in words)
                {
                    bool inside = words.Count == 1
                        ? w.IndexOf(text, StringComparison.Ordinal) >= 0
                        : w.StartsWith(text, StringComparison.Ordinal);
                    if (inside)
                    {
                        return true;
                    }
                }
            }
            for (int start = 0; start < words.Count; start++)
            {
                string run = "";
                for (int i = start; i < words.Count; i++)
                {
                    run += words[i];
                    if (run.Length >= text.Length)
                    {
                        if (run == text)
                        {
                            return true;
                        }
                        break;
                    }
                }
            }
            return false;
        }

        /// <summary>Every phrase's words and its kind, longest first.</summary>
        private static readonly Lazy<List<(string[] Words, KindRule Rule)>> Phrases =
            new Lazy<List<(string[] Words, KindRule Rule)>>(() =>
            {
                var list = new List<(string[] Words, KindRule Rule)>();
                foreach (KindRule rule in Kinds)
                {
                    foreach (string phrase in rule.Phrases)
                    {
                        list.Add((phrase.Split(' '), rule));
                    }
                }
                // Longest first; phrases as long keep the file's order.
                var sorted = new List<(string[] Words, KindRule Rule)>(list);
                sorted.Sort((a, b) =>
                {
                    int byLength = Length(b.Words).CompareTo(Length(a.Words));
                    return byLength != 0 ? byLength : list.IndexOf(a).CompareTo(list.IndexOf(b));
                });
                return sorted;
            });

        private static int Length(string[] words)
        {
            int n = 0;
            foreach (string w in words)
            {
                n += w.Length;
            }
            return n;
        }

        private static bool InARow(List<string> words, string[] phrase)
        {
            for (int start = 0; start + phrase.Length <= words.Count; start++)
            {
                bool all = true;
                for (int i = 0; i < phrase.Length && all; i++)
                {
                    all = words[start + i] == phrase[i];
                }
                if (all)
                {
                    return true;
                }
            }
            return false;
        }

        /// <summary>
        /// The words of a name in lower case: <c>m_CurrentHP</c> is
        /// <c>current</c>, <c>hp</c>; <c>&lt;MaxHealth&gt;k__BackingField</c> is
        /// <c>max</c>, <c>health</c>.
        /// </summary>
        public static List<string> Words(string name)
        {
            string text = BackingFieldName(name) ?? name;
            if (text.StartsWith("m_", StringComparison.Ordinal))
            {
                text = text.Substring(2);
            }
            var words = new List<string>();
            var current = new StringBuilder();
            void Flush()
            {
                if (current.Length > 0)
                {
                    words.Add(current.ToString().ToLowerInvariant());
                    current.Clear();
                }
            }
            for (int i = 0; i < text.Length; i++)
            {
                char c = text[i];
                if (!char.IsLetter(c))
                {
                    Flush();
                    continue;
                }
                if (char.IsUpper(c) && current.Length > 0)
                {
                    char before = text[i - 1];
                    bool nextIsLower = i + 1 < text.Length && char.IsLower(text[i + 1]);
                    // "currentHP" splits before H; "HPRegen" splits before R.
                    if (char.IsLower(before) || (char.IsUpper(before) && nextIsLower))
                    {
                        Flush();
                    }
                }
                current.Append(c);
            }
            Flush();
            return words;
        }

        /// <summary><c>Health</c> for <c>&lt;Health&gt;k__BackingField</c>, otherwise null.</summary>
        public static string? BackingFieldName(string name)
        {
            if (name.Length > 2 && name[0] == '<')
            {
                int close = name.IndexOf('>');
                if (close > 1)
                {
                    return name.Substring(1, close - 1);
                }
            }
            return null;
        }
    }

    /// <summary>One kind of value: its name, how likely a player wants it, and the words that name it.</summary>
    internal sealed class KindRule
    {
        public KindRule(string name, string group, int score, bool switchOnly, string[] words, string[] phrases, string[] keep)
        {
            Name = name;
            Group = group;
            Score = score;
            SwitchOnly = switchOnly;
            Words = new HashSet<string>(words, StringComparer.Ordinal);
            Phrases = phrases;
            Keep = new HashSet<string>(keep, StringComparer.Ordinal);
        }

        public string Name { get; }

        /// <summary>The kind's group in the app: <c>player</c>, <c>movement</c> and so on.</summary>
        public string Group { get; }
        public int Score { get; }

        /// <summary>Only ever a bool switch, like god mode.</summary>
        public bool SwitchOnly { get; }
        public HashSet<string> Words { get; }

        /// <summary>Words in a row, like <c>walk speed</c> in <c>maxWalkSpeed</c>.</summary>
        public string[] Phrases { get; }

        /// <summary>Penalty words that do not count against this kind: <c>time</c> in <c>reloadTime</c>.</summary>
        public HashSet<string> Keep { get; }
    }

    /// <summary>What <see cref="ValueNames.Classify"/> found.</summary>
    public sealed class NameMatch
    {
        public NameMatch(string kind, int score, bool isMax)
        {
            Kind = kind;
            Score = score;
            IsMax = isMax;
        }

        /// <summary>
        /// <c>health</c>, <c>money</c> and so on. Bool switches are
        /// <c>god</c>, or <c>switch-</c> and a kind, like <c>switch-ammo</c>
        /// for <c>infiniteAmmo</c>.
        /// </summary>
        public string Kind { get; }
        public int Score { get; }

        /// <summary>A limit (<c>maxHealth</c>) rather than the value itself.</summary>
        public bool IsMax { get; }
    }
}
