using System.Reflection;
using Zazam.PayloadCore;
using Zazam.PayloadCore.Tests.FakeGame;
using Zazam.PayloadCore.Tests.FinderGame;

namespace Zazam.PayloadCore.Tests
{
    public class ValueNamesTests
    {
        [Theory]
        [InlineData("m_CurrentHP", "current hp")]
        [InlineData("<MaxHealth>k__BackingField", "max health")]
        [InlineData("HPRegen", "hp regen")]
        [InlineData("moveSpeed", "move speed")]
        [InlineData("_player_gold", "player gold")]
        [InlineData("ammo2", "ammo")]
        public void SplitsNamesIntoWords(string name, string words)
        {
            Assert.Equal(words, string.Join(" ", ValueNames.Words(name)));
        }

        [Theory]
        [InlineData("health", false, "health")]
        [InlineData("m_CurrentHP", false, "health")]
        [InlineData("currenthealth", false, "health")]
        [InlineData("Money", false, "money")]
        [InlineData("runSpeed", false, "run-speed")]
        [InlineData("walkSpeed", false, "walk-speed")]
        [InlineData("maxWalkSpeedCrouched", false, "crouch-speed")]
        [InlineData("speed", false, "speed")]
        [InlineData("reloadTime", false, "reload")]
        [InlineData("ReloadSpeedMultiplier", false, "reload")]
        [InlineData("instantReload", true, "switch-reload")]
        [InlineData("fireRate", false, "fire-rate")]
        [InlineData("recoilAmount", false, "recoil")]
        [InlineData("ammoInClip", false, "ammo")]
        [InlineData("noClip", true, "noclip")]
        [InlineData("wantedLevel", false, "detection")]
        [InlineData("disableDetection", true, "switch-detection")]
        [InlineData("scrap", false, "resources")]
        [InlineData("skillPoints", false, "ability-points")]
        [InlineData("craftingTime", false, "crafting")]
        [InlineData("mana", false, "mana")]
        [InlineData("godMode", true, "god")]
        [InlineData("infiniteAmmo", true, "switch-ammo")]
        [InlineData("stamina", false, "stamina")]
        [InlineData("detectionPercent", false, "detection")]
        [InlineData("suspicionLevel", false, "detection")]
        [InlineData("playerVisibility", false, "visibility")]
        [InlineData("noisePercent", false, "visibility")]
        [InlineData("isInvisible", true, "stealth")]
        public void KnowsCommonValues(string name, bool isBool, string kind)
        {
            NameMatch? match = ValueNames.Classify(name, new[] { "PlayerController" }, isBool);
            Assert.NotNull(match);
            Assert.Equal(kind, match!.Kind);
        }

        [Fact]
        public void WorldValuesAreNotThePlayers()
        {
            Assert.Equal("time-of-day", ValueNames.Classify("timeOfDay", new[] { "WorldClock" }, false)?.Kind);
            // A play timer on the player is not the world's clock.
            Assert.Null(ValueNames.Classify("timeOfDay", new[] { "PlayerController" }, false));
        }

        [Theory]
        [InlineData("lifetime", false)]
        [InlineData("isHealthLow", true)]
        [InlineData("godMode", false)]
        [InlineData("isAlerted", true)]
        [InlineData("isReloading", true)]
        [InlineData("hasNoAmmo", true)]
        [InlineData("invisibility", false)]
        [InlineData("spawnIndex", false)]
        [InlineData("colorTint", false)]
        public void IgnoresOtherNames(string name, bool isBool)
        {
            Assert.Null(ValueNames.Classify(name, new[] { "PlayerController" }, isBool));
        }

        [Fact]
        public void EnemiesAndInterfacesDoNotCount()
        {
            Assert.Null(ValueNames.Classify("health", new[] { "EnemyHealth" }, false));
            Assert.Null(ValueNames.Classify("health", new[] { "HealthBarUI" }, false));
            Assert.NotNull(ValueNames.Classify("health", new[] { "Damageable" }, false));
        }

        [Fact]
        public void TheDetectionMeterRanksAboveVisibility()
        {
            // Thief Simulator: detectionPercent fills up until the police
            // come; playerVisibility is rewritten by the game every frame.
            var context = new[] { "PlayerController" };
            int detection = ValueNames.Classify("detectionPercent", context, false)!.Score;
            int visibility = ValueNames.Classify("playerVisibility", context, false)!.Score;
            Assert.True(detection > visibility);
            Assert.Null(ValueNames.Classify("alertAmount", new[] { "HumanAIObject" }, false));
        }

        [Fact]
        public void ThePlayersOwnValueScoresHigher()
        {
            int player = ValueNames.Classify("health", new[] { "PlayerHealth" }, false)!.Score;
            int other = ValueNames.Classify("health", new[] { "Crate" }, false)!.Score;
            int max = ValueNames.Classify("maxHealth", new[] { "PlayerHealth" }, false)!.Score;
            int regen = ValueNames.Classify("healthRegenRate", new[] { "PlayerHealth" }, false)?.Score ?? 0;
            Assert.True(player > other);
            Assert.True(player > max);
            Assert.True(max > regen);
            Assert.True(ValueNames.Classify("maxHealth", new[] { "PlayerHealth" }, false)!.IsMax);
        }

        [Theory]
        [InlineData("CurrentHitPoint", "PlayerContext", "health")]
        [InlineData("currenthealth", "PlayerStats", "health")]
        [InlineData("maxwalkspeed", "PlayerMovement", "walk-speed")]
        public void ReadsWordsWrittenTogether(string name, string context, string kind)
        {
            Assert.Equal(kind, ValueNames.Classify(name, new[] { context }, false)?.Kind);
        }

        [Fact]
        public void NoWordAcrossTwoWords()
        {
            // PreLoading and PreloadTimer hold "reload" only across a word's edge.
            Assert.Null(ValueNames.Classify("PreLoadingWaitFrameCounter", new[] { "GimmickManager" }, false));
            Assert.NotEqual("reload", ValueNames.Classify("PreloadTimer", new[] { "PlayerLoader" }, false)?.Kind);
        }

        /// <summary>Names that a Resident Evil 4 test turned into harmful cheats.</summary>
        [Theory]
        [InlineData("PreLoadingWaitFrameCounter", "chainsaw.GimmickManager")]
        [InlineData("Speed", "chainsaw.CharacterConfiguration|NavigationSupporterConfiguration")]
        [InlineData("GravitationalAcceleration", "chainsaw.AutoWalkCharacter|PlayerBodyUpdater|GroundAdsorber")]
        [InlineData("CurrentDamageAction", "chainsaw.AutoWalkCharacter|PlayerHeadUpdater|ActionDriver")]
        [InlineData("CurrentWaterDepth", "chainsaw.CharacterBodyUpdater|NatureConditionDriver")]
        [InlineData("Exp", "chainsaw.PlayerBodyUpdater|DampingMoveDir|chainsaw.DampingFloat")]
        [InlineData("AlertPlayerHitValue", "chainsaw.GmChickenFsmCondition_Base|Chicken")]
        [InlineData("PriorityLevel", "chainsaw.PlayerBaseContext|OccupiedInfo")]
        [InlineData("PressWeight", "chainsaw.PlayerBodyUpdater|HitController")]
        [InlineData("HP", "chainsaw.CharacterBackup")]
        [InlineData("AcquiredPtas", "share.AnalysisLogManagerAccessor")]
        [InlineData("CurrentTime", "chainsaw.PhonemeSequencePlayer")]
        [InlineData("CurrentItemCount", "chainsaw.KeyItemInventoryItemSaveData|Item")]
        [InlineData("s_numResources", "GameResources")]
        [InlineData("resourcesVersion", "SwrveIntegration")]
        [InlineData("initialFoodAmount", "SwrveEventsManager")]
        public void LeavesOutWhatBrokeARealGame(string name, string context)
        {
            Assert.Null(ValueNames.Classify(name, context.Split('|'), false));
        }

        /// <summary>Deep Rock Galactic, Monster Hunter Rise, Stardew Valley, Minecraft Dungeons and CODE VEIN.</summary>
        [Theory]
        [InlineData("DARKENING_SPEED", "UMG_PartyPlayerPortrait_C")]
        [InlineData("healthPercentage", "UMG_HealthWarningFrame_C")]
        [InlineData("StreakBalance", "AvatarCustomizeComponent|Parameter|Hair")]
        [InlineData("HealthInsuranceStatus", "BP_PlayerState_SpaceRig_C")]
        [InlineData("TotalClockTime", "BP_PlayerCharacter_C")]
        [InlineData("TotalGoldMined", "PlayerStatsComponent")]
        [InlineData("ShieldRegenTimeline_Pitch_4F1C0D6B4B8A1F2E9C3D5A7B6E8F0A12", "BP_PlayerCharacter_C")]
        [InlineData("_EnableHP", "snow.player.KitchenSkill_002")]
        [InlineData("_EquipSkill_043_MotSpeed", "snow.player.EquipSkillParameter")]
        [InlineData("xVelocity", "Farmer")]
        [InlineData("_cursorSpeed", "StardewValley.Game1")]
        [InlineData("speed", "StardewValley.Menus.MoneyDial")]
        [InlineData("_OnOffSpeed", "snow.player.PlayerFlashlight")]
        [InlineData("_QuestLife", "snow.QuestManager")]
        [InlineData("_OnibiPowerUpTiemr", "snow.player.PlayerData")]
        [InlineData("CustomWeaponBuildupCount", "snow.data.EquipDataManager")]
        [InlineData("AmmoCount", "chainsaw.DropItemManager")]
        [InlineData("Life", "chainsaw.WindDirectional|Wind")]
        [InlineData("_LastLoadedPtas", "chainsaw.InventoryManager")]
        [InlineData("_AmmoMaxLevel", "chainsaw.CommonLevelInWeapon")]
        [InlineData("BuildCost", "StardewValley.GameData.Buildings.BuildingData")]
        [InlineData("score", "StardewValley.Minigames.TargetGame")]
        [InlineData("daysUntilHouseUpgrade", "StardewValley.Farmer")]
        [InlineData("gameTimeInterval", "StardewValley.Game1")]
        [InlineData("Level", "VanityMasterySave")]
        [InlineData("MinModifierAttackCooldown", "DifficultyManager")]
        [InlineData("isOverlayReloadCount", "snow.HardwareDevice")]
        [InlineData("_KijinBulletTimer", "snow.player.PlayerData")]
        [InlineData("Exposure", "snow.SnowIBL")]
        [InlineData("_AmmoMax", "chainsaw.WeaponItemDefinition")]
        [InlineData("VolumetricFogCount", "chainsaw.VolumetricFogController")]
        [InlineData("Speed", "prototype.WalkInterpolationData2")]
        [InlineData("_SpeedAtFovMax", "chainsaw.PlayerCameraController")]
        [InlineData("_RemainingAmmoCount", "chainsaw.TutorialAdditionalCondition_CheckMagAmmo")]
        public void LeavesOutWhatOtherRealGamesShowed(string name, string context)
        {
            Assert.Null(ValueNames.Classify(name, context.Split('|'), false));
        }

        [Theory]
        [InlineData("AvailableEnergy_2_C5BC05CA40C1AA7BF131B098C2D8D79F", "AvailableEnergy")]
        [InlineData("Health", "Health")]
        [InlineData("Ammo_Count_2", "Ammo_Count_2")]
        [InlineData("_2_C5BC05CA40C1AA7BF131B098C2D8D79F", "_2_C5BC05CA40C1AA7BF131B098C2D8D79F")]
        public void ReadsBlueprintStructMembersByName(string stored, string name)
        {
            Assert.Equal(name, ValueNames.StructMemberName(stored));
        }

        [Fact]
        public void ANamespaceNeverMakesAClassThePlayers()
        {
            Assert.True(ValueNames.ContextScore(new[] { "snow.player.EquipSkillParameter" }) < 0);
            Assert.True(ValueNames.ContextScore(new[] { "snow.player.PlayerQuestBase" }) > 0);
            Assert.True(ValueNames.ContextScore(new[] { "app.gui.PlayerHud" }) < 0);
            Assert.True(ValueNames.ContextScore(new[] { "res://player/stats.gd" }) > 0);
            ValueNames.SplitNamespace("app.List<app.Player>", out string space, out string name);
            Assert.Equal(("app", "List<app.Player>"), (space, name));
            ValueNames.SplitNamespace("", out space, out name);
            Assert.Equal(("", ""), (space, name));
            Assert.Equal("time-of-day", ValueNames.Classify("timeOfDay", new[] { "StardewValley.Game1" }, false)?.Kind);
            Assert.Equal("god", ValueNames.Classify("temporarilyInvincible", new[] { "StardewValley.Farmer" }, true)?.Kind);
        }

        [Theory]
        [InlineData("CurrPTAS", "chainsaw.InventoryManager", false, "money")]
        [InlineData("CurrSpinelCount", "chainsaw.InGameShopManager", false, "money")]
        [InlineData("CurrentHitPoint", "chainsaw.PlayerBaseContext|HitPoint|chainsaw.HitPoint", false, "health")]
        [InlineData("CurrentAmmoCount", "chainsaw.WeaponItem", false, "ammo")]
        [InlineData("Immortal", "chainsaw.PlayerBaseContext", true, "god")]
        public void KeepsWhatWasRightInARealGame(string name, string context, bool isBool, string kind)
        {
            Assert.Equal(kind, ValueNames.Classify(name, context.Split('|'), isBool)?.Kind);
        }

        /// <summary>Fallout Shelter keeps what the vault has in Vault.m_storage.m_resources.</summary>
        [Theory]
        [InlineData("m_nuka", "resources")]
        [InlineData("m_food", "resources")]
        [InlineData("m_power", "resources")]
        [InlineData("m_stimPack", "resources")]
        [InlineData("m_dummyUltracite", null)]
        public void AStoresMembersAreItsAmounts(string name, string? kind)
        {
            var context = new[] { "Vault", "m_storage", "VaultStorage", "m_resources", "GameResources" };
            Assert.Equal(kind, ValueNames.Classify(name, context, false)?.Kind);
        }

        [Theory]
        [InlineData("m_maxResources")]
        [InlineData("m_InitialResources")]
        [InlineData("m_bonusResources")]
        [InlineData("m_lastDelta")]
        public void AStoresLimitsAndStartValuesAreNot(string holder)
        {
            var context = new[] { "Vault", "m_storage", "VaultStorage", holder, "GameResources" };
            Assert.Null(ValueNames.Classify("m_food", context, false));
            Assert.Null(ValueNames.Classify("m_nuka", context, false));
        }
    }

    // Both change or read the test game's static values (GameRules.gravity):
    // not at the same time.
    [Collection("Game statics")]
    public class ValueFinderTests
    {
        private static readonly IReadOnlyList<Assembly> TestAssembly = new[] { typeof(PlayerController).Assembly };

        private static IReadOnlyList<FoundValue> Find(FakeWorld world)
        {
            var reader = new TargetReader(new TypeLookup(() => TestAssembly), world);
            return reader.NewFinder().Find();
        }

        private static FakeWorld World(PlayerController? player = null) =>
            new FakeWorld()
                .Add(player ?? new PlayerController())
                .Add(new EnemyHealth())
                .Add(new HealthBarUI())
                .Add(new Unrelated());

        private static FoundValue? At(IReadOnlyList<FoundValue> found, string className, string path) =>
            found.FirstOrDefault(f => f.ClassName == className && f.Path == path);

        public ValueFinderTests()
        {
            Economy.Instance = new Economy();
        }

        [Fact]
        public void FindsThePlayersValuesWithTheirCurrentValue()
        {
            var found = Find(World(new PlayerController()));
            FoundValue hp = At(found, "PlayerController", "m_CurrentHP")!;
            Assert.Equal("health", hp.Kind);
            Assert.Equal(Scope.All, hp.Scope);
            Assert.Equal("int", hp.ValueType);
            Assert.Equal(80L, hp.Value);
            Assert.Equal(1, hp.Count);

            FoundValue speed = At(found, "PlayerController", "moveSpeed")!;
            Assert.Equal("walk-speed", speed.Kind);
            Assert.Equal("float", speed.ValueType);
            Assert.Equal(5.5f, speed.Value);

            Assert.Equal("god", At(found, "PlayerController", "godMode")!.Kind);
            Assert.True(At(found, "PlayerController", "maxHealth")!.IsMax);
            Assert.Equal("jump", At(found, "PlayerController", "JumpForce")!.Kind);
        }

        [Fact]
        public void LooksIntoHeldObjectsAndDictionaries()
        {
            var found = Find(World());
            Assert.Equal(50.0f, At(found, "PlayerController", "stats.stamina")!.Value);
            Assert.Equal("ammo", At(found, "PlayerController", "stats.ammo")!.Kind);
            FoundValue currency = At(found, "PlayerController", "runStats[currency]")!;
            Assert.Equal("money", currency.Kind);
            Assert.Equal(1500L, currency.Value);
            Assert.Null(At(found, "PlayerController", "runStats[deaths]"));
            FoundValue coins = At(found, "PlayerController", "wallet.coins")!;
            Assert.Equal("money", coins.Kind);
            Assert.Equal(250L, coins.Value);
            Assert.Null(At(found, "PlayerController", "limits.maxAmmo"));
        }

        [Fact]
        public void LooksTwoObjectsDeep()
        {
            var found = Find(new FakeWorld().Add(new Vault()));
            FoundValue caps = At(found, "Vault", "m_storage.m_resources.m_Resources[0]")!;
            Assert.Equal("resources", caps.Kind);
            Assert.Equal("Nuka", caps.Label);
            Assert.Equal(800.0f, caps.Value);
            Assert.Equal("Energy", At(found, "Vault", "m_storage.m_resources.m_Resources[2]")!.Label);
            Assert.Equal("resources", At(found, "Vault", "m_storage.m_resources.m_Resources[5]")!.Kind);
            Assert.Null(At(found, "Vault", "m_storage.m_resources.m_Resources[4]"));
            Assert.Null(At(found, "Vault", "m_storage.m_resources.m_Resources[6]"));
            // The copies beside the table and the limits are left out.
            Assert.Null(At(found, "Vault", "m_storage.m_resources.m_nuka"));
            Assert.Null(At(found, "Vault", "m_storage.m_maxResources.m_Resources[1]"));
        }

        [Fact]
        public void FindsStaticValuesAndSingletons()
        {
            var found = Find(World());
            FoundValue money = At(found, "GameState", "money")!;
            Assert.Equal(Scope.Static, money.Scope);
            Assert.Equal(10L, money.Value);
            FoundValue gold = At(found, "Economy", "Instance.gold")!;
            Assert.Equal(Scope.Static, gold.Scope);
            Assert.Equal(99L, gold.Value);
            // Constants and readonly fields cannot be changed.
            Assert.Null(At(found, "GameState", "MaxLives"));
            Assert.Null(At(found, "GameState", "startMoney"));
        }

        [Fact]
        public void LeavesOutEnemiesInterfaceAndOtherValues()
        {
            var found = Find(World());
            Assert.DoesNotContain(found, f => f.ClassName == "EnemyHealth");
            Assert.DoesNotContain(found, f => f.ClassName == "HealthBarUI");
            Assert.DoesNotContain(found, f => f.ClassName == "Unrelated");
            Assert.DoesNotContain(found, f => f.Path == "state" || f.Path == "playerName");
            // Backing fields are reached through their property.
            Assert.DoesNotContain(found, f => f.Path.StartsWith("<", StringComparison.Ordinal));
        }

        [Fact]
        public void BestCandidatesComeFirst()
        {
            var found = Find(World());
            int hp = found.ToList().FindIndex(f => f.Path == "m_CurrentHP" && f.ClassName == "PlayerController");
            int max = found.ToList().FindIndex(f => f.Path == "maxHealth" && f.ClassName == "PlayerController");
            Assert.True(hp >= 0 && hp < max);
            for (int i = 1; i < found.Count; i++)
            {
                Assert.True(found[i - 1].Score >= found[i].Score);
            }
        }

        [Fact]
        public void AClassWithoutLiveInstancesIsLeftOut()
        {
            var found = Find(new FakeWorld().Add(new Unrelated()));
            Assert.DoesNotContain(found, f => f.ClassName == "PlayerController");
            // Static values do not need an instance.
            Assert.NotNull(At(found, "GameState", "money"));
        }

        [Fact]
        public void EveryFoundPathCanBeReadBack()
        {
            var world = World();
            var reader = new TargetReader(new TypeLookup(() => TestAssembly), world);
            foreach (FoundValue f in reader.NewFinder().Find().Where(f => f.Value != null))
            {
                ReadResult result = reader.Read(new Target(f.ClassName, f.Path, f.Scope));
                Assert.Equal(Convert.ToDouble(f.Value is bool b ? (b ? 1 : 0) : f.Value),
                    Convert.ToDouble(result.Value is bool rb ? (rb ? 1 : 0) : result.Value));
            }
        }

        [Fact]
        public void TheSessionAnswersDiscover()
        {
            var lookup = new TypeLookup(() => TestAssembly);
            var reader = new TargetReader(lookup, World());
            var session = new Session(() => Tokens.Good, reader, new GameChanges(reader), "0.1.0", "2022.3.67f1");
            session.Handle(Tokens.Hello(1, Tokens.Good), out _);
            string reply = session.Handle("{\"seq\":2,\"cmd\":\"discover\"}", out bool end);
            Assert.False(end);
            Assert.StartsWith("{\"seq\":2,\"ok\":true,\"found\":[{", reply);
            Assert.Contains("\"path\":\"m_CurrentHP\"", reply);
        }

        [Fact]
        public void EngineAndLoaderAssembliesAreNotTheGame()
        {
            Assert.False(ValueFinder.IsGameAssembly(typeof(object).Assembly));
            Assert.False(ValueFinder.IsGameAssembly(typeof(ValueFinder).Assembly));
            Assert.False(ValueFinder.IsGameAssembly(typeof(FactAttribute).Assembly));
            Assert.True(ValueFinder.IsGameAssembly(typeof(PlayerController).Assembly));
        }
    }
}

namespace Zazam.PayloadCore.Tests.FinderGame
{
#pragma warning disable CS0414, CS0649, CS0169, IDE0051, IDE0044

    public enum MoveState
    {
        Idle,
        Running,
    }

    public class PlayerStats
    {
        public float stamina = 50f;
        public int ammo = 30;
    }

    public class Wallet
    {
        public int coins = 250;
    }

    public struct Limits
    {
        public int maxAmmo;
    }

    public class PlayerController : EngineObject
    {
        private int m_CurrentHP = 80;
        public int maxHealth = 100;
        public float moveSpeed = 5.5f;
        public float JumpForce { get; set; } = 7f;
        public bool godMode;
        public float healthRegenRate = 1f;
        public string playerName = "me";
        public MoveState state = MoveState.Idle;
        public PlayerStats stats = new PlayerStats();
        // Only the reference is readonly: the coins inside change.
        public readonly Wallet wallet = new Wallet();
        // A readonly struct never changes.
        public readonly Limits limits = new Limits { maxAmmo = 90 };
        public Dictionary<string, int> runStats = new() { ["currency"] = 1500, ["deaths"] = 2 };
    }

    public class EnemyHealth : EngineObject
    {
        public int health = 40;
    }

    public class HealthBarUI : EngineObject
    {
        public float health = 1f;
    }

    public enum EResource { Nuka, Food, Energy, Water, CraftedOutfit, NukaColaQuantum, DummyUltracite, Count }

    public class GameResources
    {
        // Only read when an old save is loaded: the table is what counts.
        public float m_nuka = 1f;
        public float m_food = 1f;
        public float[] m_Resources = { 800f, 120f, 90f, 60f, 2f, 5f, 0f };

        public float this[EResource r]
        {
            get => m_Resources[(int)r];
            set => m_Resources[(int)r] = value;
        }
    }

    public class VaultStorage
    {
        public GameResources m_resources = new GameResources();
        public GameResources m_maxResources = new GameResources();
    }

    public class Vault : EngineObject
    {
        private VaultStorage m_storage = new VaultStorage();
    }

    public class Unrelated : EngineObject
    {
        public int foo = 3;
    }

    public static class GameState
    {
        public static int money = 10;
        public const int MaxLives = 3;
        public static readonly int startMoney = 5;
    }

    public class Economy
    {
        public static Economy? Instance;
        public int gold = 99;
    }
}
