using System;
using System.Collections.Generic;
using System.Globalization;
using System.Runtime.CompilerServices;

namespace Zazam.PayloadCore
{
    /// <summary>
    /// Every value Zazam has changed in the game: what was there before, and
    /// which values are frozen. Lets the payload put the game back the way it
    /// was on <c>unload</c>, when the app goes away and when the game closes.
    /// </summary>
    /// <remarks>
    /// Used only from the game's main thread, so it needs no locks.
    /// </remarks>
    public sealed class GameChanges
    {
        /// <summary>
        /// Frozen targets look for new instances (a player who spawned, say)
        /// every this many ticks, and write to the ones they know in between.
        /// </summary>
        public const int RefreshEveryTicks = 30;

        private readonly TargetReader _reader;
        private readonly Dictionary<string, Change> _changes = new Dictionary<string, Change>();
        // Kept in order, so restores and ticks always run the same way.
        private readonly List<Change> _order = new List<Change>();

        public GameChanges(TargetReader reader)
        {
            _reader = reader;
        }

        /// <summary>How many targets have been changed and not put back.</summary>
        public int Count => _order.Count;

        /// <summary>
        /// Writes <paramref name="value"/> once to every instance the target
        /// matches and returns how many that was. A frozen target is refused:
        /// the freeze would undo the write on the next frame.
        /// </summary>
        public int Set(Target target, object value)
        {
            if (_changes.TryGetValue(target.Key, out Change? existing) && existing.Frozen)
            {
                throw new ProtocolException(ErrorCodes.BadRequest,
                    target + " is frozen. Unfreeze it first, or freeze it again with the new value.");
            }
            ResolvedTarget resolved = _reader.Resolve(target);
            IReadOnlyList<object?> roots = _reader.FindRoots(resolved);
            Change change = existing ?? Add(resolved);
            foreach (object? root in roots)
            {
                change.Write(_reader, root, value);
            }
            return roots.Count;
        }

        /// <summary>
        /// Writes <paramref name="value"/> now and on every <see cref="Tick"/>
        /// until <see cref="Unfreeze"/>. Freezing a frozen target again only
        /// changes the value. Returns how many instances were written.
        /// With <paramref name="refillBelow"/> (a percent, 1 to 99) the value
        /// moves as in the normal game and is only filled back up when it
        /// drops below that percent of the kept value.
        /// </summary>
        public int Freeze(Target target, object value, bool keepEach = false, double refillBelow = 0)
        {
            _changes.TryGetValue(target.Key, out Change? existing);
            ResolvedTarget resolved = _reader.Resolve(target);
            IReadOnlyList<object?> roots = _reader.FindRoots(resolved);
            Change change = existing ?? Add(resolved);
            change.Freeze(value, roots, keepEach, refillBelow);
            foreach (object? root in roots)
            {
                change.Keep(_reader, root);
            }
            return roots.Count;
        }

        /// <summary>Stops a freeze and puts the old values back.</summary>
        public void Unfreeze(Target target)
        {
            if (!_changes.TryGetValue(target.Key, out Change? change) || !change.Frozen)
            {
                throw new ProtocolException(ErrorCodes.BadRequest, target + " is not frozen.");
            }
            change.RestoreAll(_reader);
            _changes.Remove(target.Key);
            _order.Remove(change);
        }

        /// <summary>
        /// Keeps frozen values written. Call once a frame from the main thread.
        /// Never throws: a value that cannot be written right now (in a menu,
        /// say) is tried again next time.
        /// </summary>
        public void Tick()
        {
            foreach (Change change in _order)
            {
                if (change.Frozen)
                {
                    change.Tick(_reader);
                }
            }
        }

        /// <summary>
        /// Puts every changed value back, in reverse order, and forgets them.
        /// Never throws: values that are gone are skipped.
        /// </summary>
        public void RestoreAll()
        {
            for (int i = _order.Count - 1; i >= 0; i--)
            {
                _order[i].RestoreAll(_reader);
            }
            _order.Clear();
            _changes.Clear();
        }

        private Change Add(ResolvedTarget resolved)
        {
            var change = new Change(resolved);
            _changes.Add(resolved.Target.Key, change);
            _order.Add(change);
            return change;
        }

        /// <summary>One changed target and the original value of each instance it wrote to.</summary>
        private sealed class Change
        {
            /// <summary>Stands in for the missing instance of a static target.</summary>
            private static readonly object StaticRoot = new object();

            private readonly ResolvedTarget _target;
            private readonly Dictionary<object, object?> _originals = new Dictionary<object, object?>(SameObject.Instance);
            private readonly List<object> _written = new List<object>();
            private List<object?> _frozenRoots = new List<object?>();
            private object? _frozenValue;
            private bool _keepEach;
            private double _refillBelow;
            // With a refill: what each instance is filled up to (with
            // keep-each its own value from when it was first seen). A refill
            // is like the game's own healing, so nothing here is put back.
            private readonly Dictionary<object, object?> _full = new Dictionary<object, object?>(SameObject.Instance);
            private int _ticks;

            public Change(ResolvedTarget target)
            {
                _target = target;
            }

            public bool Frozen => _frozenValue != null;

            /// <summary>Writes, remembering the original the first time this instance is written.</summary>
            public void Write(TargetReader reader, object? root, object value)
            {
                object key = root ?? StaticRoot;
                object? old = reader.Write(_target, root, value);
                if (!_originals.ContainsKey(key))
                {
                    _originals.Add(key, old);
                    _written.Add(key);
                }
            }

            /// <summary>
            /// Writes the frozen value at one instance: the freeze's value, or
            /// with keep-each the instance's own value from when it was first seen.
            /// </summary>
            public void Keep(TargetReader reader, object? root)
            {
                if (_refillBelow > 0)
                {
                    Refill(reader, root);
                    return;
                }
                if (!_keepEach)
                {
                    Write(reader, root, _frozenValue!);
                    return;
                }
                object key = root ?? StaticRoot;
                if (!_originals.ContainsKey(key))
                {
                    _originals.Add(key, reader.Current(_target, root));
                    _written.Add(key);
                }
                reader.Restore(_target, root, _originals[key]);
            }

            /// <summary>
            /// Fills the value back up when it has dropped below the refill
            /// percent of what it is kept at, and leaves it alone otherwise.
            /// </summary>
            private void Refill(TargetReader reader, object? root)
            {
                object key = root ?? StaticRoot;
                object? now = reader.Current(_target, root);
                if (!_keepEach)
                {
                    if (Below(now, _frozenValue))
                    {
                        reader.Write(_target, root, _frozenValue!);
                    }
                    return;
                }
                if (!_full.TryGetValue(key, out object? full))
                {
                    // What it has now is what it is filled up to.
                    _full.Add(key, now);
                    return;
                }
                if (Below(now, full))
                {
                    reader.Restore(_target, root, full);
                }
            }

            private bool Below(object? now, object? full) =>
                AsNumber(now) is double n && AsNumber(full) is double f && n < f * _refillBelow / 100.0;

            /// <summary>A number the game or the wire holds, or null for anything else.</summary>
            private static double? AsNumber(object? value)
            {
                if (value == null || value is bool || value is string || value is char || !(value is IConvertible number))
                {
                    return null;
                }
                try
                {
                    double d = number.ToDouble(CultureInfo.InvariantCulture);
                    return double.IsNaN(d) ? (double?)null : d;
                }
                catch (Exception)
                {
                    return null;
                }
            }

            public void Freeze(object value, IReadOnlyList<object?> roots, bool keepEach, double refillBelow)
            {
                _keepEach = keepEach;
                _refillBelow = refillBelow;
                _frozenValue = value;
                _frozenRoots = new List<object?>(roots);
                _ticks = 0;
            }

            public void Tick(TargetReader reader)
            {
                _ticks++;
                if (_ticks >= RefreshEveryTicks)
                {
                    _ticks = 0;
                    try
                    {
                        _frozenRoots = new List<object?>(reader.FindRoots(_target));
                    }
                    catch (Exception)
                    {
                        // No instance right now. Wait for one.
                        _frozenRoots.Clear();
                    }
                }
                foreach (object? root in _frozenRoots)
                {
                    if (reader.IsGone(root))
                    {
                        continue;
                    }
                    try
                    {
                        Keep(reader, root);
                    }
                    catch (Exception)
                    {
                        // Not reachable this frame; try again on the next one.
                    }
                }
            }

            public void RestoreAll(TargetReader reader)
            {
                _frozenValue = null;
                _frozenRoots.Clear();
                _full.Clear();
                for (int i = _written.Count - 1; i >= 0; i--)
                {
                    object key = _written[i];
                    object? root = ReferenceEquals(key, StaticRoot) ? null : key;
                    try
                    {
                        reader.Restore(_target, root, _originals[key]);
                    }
                    catch (Exception)
                    {
                        // The value is gone or cannot be reached any more: nothing to put back.
                    }
                }
                _written.Clear();
                _originals.Clear();
            }
        }

        /// <summary>Compares instances by identity, never by the game's own Equals.</summary>
        private sealed class SameObject : IEqualityComparer<object>
        {
            public static readonly SameObject Instance = new SameObject();

            public new bool Equals(object? x, object? y) => ReferenceEquals(x, y);

            public int GetHashCode(object obj) => RuntimeHelpers.GetHashCode(obj);
        }
    }
}
