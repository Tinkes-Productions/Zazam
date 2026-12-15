using System;
using System.Collections.Generic;
using System.Linq;
using System.Reflection;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// Finds a game class by the name a mod uses: either the full name
    /// (<c>Photon.Pun.PhotonNetwork</c>, nested classes with '.' or '+') or the
    /// short name (<c>PlayerHealth</c>). The index is built once and rebuilt
    /// only when new assemblies have been loaded.
    /// </summary>
    public sealed class TypeLookup
    {
        /// <summary>Unity compiles a game's own scripts into this assembly.</summary>
        public const string GameAssemblyName = "Assembly-CSharp";

        private readonly Func<IReadOnlyList<Assembly>> _assemblies;
        private Dictionary<string, List<Type>> _byFullName = new Dictionary<string, List<Type>>();
        private Dictionary<string, List<Type>> _byName = new Dictionary<string, List<Type>>();
        private int _indexedAssemblies = -1;

        /// <param name="assemblies">The assemblies to search, usually everything loaded in the game.</param>
        public TypeLookup(Func<IReadOnlyList<Assembly>> assemblies)
        {
            _assemblies = assemblies;
        }

        /// <summary>
        /// The class called <paramref name="className"/>. A short name that
        /// several classes share is resolved to the game's own class if exactly
        /// one of them is in Assembly-CSharp; otherwise the mod must use the
        /// full name. Throws <see cref="ProtocolException"/> with code
        /// <c>class-not-found</c>.
        /// </summary>
        public Type Find(string className)
        {
            var assemblies = _assemblies();
            if (assemblies.Count != _indexedAssemblies)
            {
                Rebuild(assemblies);
            }

            string key = className.Replace('+', '.');
            if (_byFullName.TryGetValue(key, out var full) && full.Count == 1)
            {
                return full[0];
            }
            var candidates = full ?? (_byName.TryGetValue(key, out var shortMatches) ? shortMatches : null);
            if (candidates == null || candidates.Count == 0)
            {
                throw new ProtocolException(ErrorCodes.ClassNotFound,
                    "No class called \"" + className + "\" is loaded in the game.");
            }
            if (candidates.Count == 1)
            {
                return candidates[0];
            }

            var fromGame = candidates.Where(t => t.Assembly.GetName().Name == GameAssemblyName).ToList();
            if (fromGame.Count == 1)
            {
                return fromGame[0];
            }
            string examples = string.Join(", ", candidates.Take(3).Select(t => t.FullName + " (" + t.Assembly.GetName().Name + ")"));
            throw new ProtocolException(ErrorCodes.ClassNotFound,
                "Several classes are called \"" + className + "\", so use the full name. For example " + examples + ".");
        }

        /// <summary>The assemblies the lookup searches.</summary>
        public IReadOnlyList<Assembly> Assemblies() => _assemblies();

        private void Rebuild(IReadOnlyList<Assembly> assemblies)
        {
            var byFullName = new Dictionary<string, List<Type>>(StringComparer.Ordinal);
            var byName = new Dictionary<string, List<Type>>(StringComparer.Ordinal);
            foreach (var assembly in assemblies)
            {
                foreach (var type in LoadableTypes(assembly))
                {
                    // Generic definitions and compiler-made classes cannot be targets.
                    if (type.IsGenericTypeDefinition || type.Name.IndexOf('`') >= 0 || type.Name.StartsWith("<", StringComparison.Ordinal))
                    {
                        continue;
                    }
                    if (type.FullName != null)
                    {
                        Add(byFullName, type.FullName.Replace('+', '.'), type);
                    }
                    Add(byName, type.Name, type);
                }
            }
            _byFullName = byFullName;
            _byName = byName;
            _indexedAssemblies = assemblies.Count;
        }

        /// <summary>
        /// The types of an assembly that loaded. A game can ship assemblies that
        /// refer to missing ones; their broken types are skipped, not fatal.
        /// </summary>
        internal static IEnumerable<Type> LoadableTypes(Assembly assembly)
        {
            try
            {
                return assembly.GetTypes();
            }
            catch (ReflectionTypeLoadException e)
            {
                return e.Types.Where(t => t != null).Select(t => t!);
            }
            catch (Exception)
            {
                return Array.Empty<Type>();
            }
        }

        private static void Add(Dictionary<string, List<Type>> index, string key, Type type)
        {
            if (!index.TryGetValue(key, out var list))
            {
                list = new List<Type>();
                index[key] = list;
            }
            list.Add(type);
        }
    }
}
