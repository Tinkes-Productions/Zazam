using System;
using System.Collections.Generic;

namespace TestGame
{
    /// <summary>
    /// A value kept in a wrapper, like Stardew Valley's NetInt: the number
    /// and the wrapper's own bookkeeping for sending it over the network.
    /// </summary>
    public sealed class NetInt
    {
        public int value;
        public int targetValue;
        public bool interpolationEnabled;
        public bool extrapolationEnabled;
        public bool interpolationWait;
        public uint minNextTick;
        public int fieldIndex;
        public object? parent;
    }

    /// <summary>Stardew Valley's Netcode, shortened: the bookkeeping every value has.</summary>
    public abstract class AbstractNetSerializable
    {
        public uint dirtyTick = uint.MaxValue;
        public uint minNextDirtyTime;
        public ushort DeltaAggregateTicks;
        public bool needsTick;
        public bool childNeedsTick;
        public object? parent;
        public string? Name { get; set; }
    }

    /// <summary>The number is kept in a generic base class, after its target value.</summary>
    public abstract class NetFieldBase<T, TSelf> : AbstractNetSerializable where TSelf : NetFieldBase<T, TSelf>
    {
        protected T targetValue = default!;
        protected T value = default!;
        protected T previousValue = default!;
        protected uint interpolationStartTick;
        protected bool interpolate;
        protected bool extrapolate;
        protected bool notifyOnTargetValueChange;
        public event Action<T>? fieldChangeEvent;
        public event Action<T>? fieldChangeVisibleEvent;

        protected NetFieldBase(T start)
        {
            targetValue = start;
            value = start;
            previousValue = start;
        }

        public T Value => value;

        public void Changed() => fieldChangeEvent?.Invoke(value);

        public void Shown() => fieldChangeVisibleEvent?.Invoke(value);
    }

    /// <summary>Stardew Valley's money: a NetIntDelta with its own limits.</summary>
    public sealed class NetIntDelta : NetFieldBase<int, NetIntDelta>
    {
        public int networkValue;
        public int DirtyThreshold;
        public int? Minimum;
        public int? Maximum;

        public NetIntDelta(int start) : base(start)
        {
        }
    }

    /// <summary>Like Stardew Valley's FarmerTeam: every value is a readonly Netcode field.</summary>
    public class FarmerTeam
    {
        public readonly NetIntDelta money = new NetIntDelta(500);
        public readonly NetIntDelta totalMoneyEarned = new NetIntDelta(12000);
    }

    public struct Movement
    {
        public float runSpeed;
        public float jumpHeight;
    }

    public class PlayerStats
    {
        public int health = 75;
        public float stamina = 40.5f;
        public bool godMode;
        public Movement movement = new Movement { runSpeed = 6.5f, jumpHeight = 1.25f };
        public NetInt money = new NetInt { value = 120 };
        public int Ammo { get; set; } = 30;
        public readonly int maxLevel = 50;
    }

    public class EnemyHealth
    {
        public int health = 10;
    }

    /// <summary>Holds the player too, as Stardew Valley's BuffManager and FarmerSprite do.</summary>
    public class BuffManager
    {
        public int gold = 7;
        public PlayerStats? Player;
    }

    /// <summary>One of many: a world full of guns, each with its own ammo.</summary>
    public class WeaponItem
    {
        public int currentAmmo = 12;
        public int goldValue = 40;
    }

    public static class GameManager
    {
        public static long gold = 999;
        public static float gameSpeed = 1f;
    }

    public static class Program
    {
        private static readonly List<object> Keep = new List<object>();

        public static void Main()
        {
            var player = new PlayerStats();
            Keep.Add(player);
            Keep.Add(new FarmerTeam());
            Keep.Add(new BuffManager { Player = player });
            for (int i = 0; i < 70; i++)
            {
                Keep.Add(new WeaponItem());
            }
            for (int i = 0; i < 3; i++)
            {
                Keep.Add(new EnemyHealth());
            }
            GameManager.gold += 1;
            GC.Collect();
            Console.WriteLine("ready " + GameManager.gold);
            Console.ReadLine();
            GC.KeepAlive(Keep);
        }
    }
}
