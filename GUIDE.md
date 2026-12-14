# Customize YSM

Want the standard version? Just [subscribe on Steam](https://steamcommunity.com/sharedfiles/filedetails/?id=3296415395) and enable YSM in WARNO's Mod Center.

Follow this guide when you want your own custom build (different air cap, deck size, multipliers, classic HUD, or combined mods). Requires Windows 10/11 (64-bit) — no Git, compiler, or coding needed.

## 1. Set up a local copy

1. In WARNO's `Mods` folder, create a fresh mod folder:
   ```powershell
   .\CreateNewMod.bat MySandbox
   ```
2. Download `Deploy-YSM.exe` from the [latest release](https://github.com/Yokaiste/YSM/releases/latest) (or [all releases](https://github.com/Yokaiste/YSM/releases) for previews), drop it inside `WARNO\Mods\MySandbox\` beside `GameData` and `CommonData`, and double-click it.
3. Run `GenerateMod.bat` in `MySandbox`, then enable `MySandbox` in WARNO's Mod Center.

> WARNO's `CreateNewMod.bat` and `GenerateMod.bat` require Python — see WARNO's `Mods\ReadMe.txt` if they fail to launch.

## 2. Tune your settings

Create (or edit) `YMB\.ymb\config.yaml` to override defaults without touching mod files:

```yaml
version: 3
mods:
  ysm:
    variables:
      planeCap: 60
      deckSlotCount: 40
      multipliers:
        cost: 1.0
        health: 1.25
        speed: 1.0
        damage: 1.0
        range: 1.0
      supplyCostMultiplier: 1.0
    patches:
      ysm.ui.ingame.dark-theme:
        enabled: false
      ysm.customization.support:
        enabled: true
        variables:
          supportRadiusMultiplier: 1.5
      ysm.customization.sellable:
        enabled: true                     # let all ground units and helicopters be sold manually
```

| Setting | Default | What it scales |
| :--- | :--- | :--- |
| `planeCap` | `297` | Aircraft cap and scrolling off-map air grid (grid needs `ysm.ui.ingame.hud`) |
| `deckSlotCount` | `80` | Cards per category in divisions, armory, and deck creator |
| `multipliers.{cost,health,speed,damage,range}` | `1.0` | `0.5` = half, `1.5` = +50%. Cost: nukes, supply vehicles/buildings, zombies. Health: zombies, fortified supply buildings. Speed: zombies. Damage: nukes, cheat-unit ammo, zombie attacks. Range: nuke radius, cheat splash, zombie attack ranges, and support auras when `ysm.customization.support` is on |
| `supplyCostMultiplier` | `1.0` | Cost of YSM supply vehicles and buildings |
| `ysm.ui.ingame.dark-theme.enabled` | `true` | Set `false` to keep WARNO's vanilla HUD colors |
| `ysm.ui.ingame.hud.enabled` | `true` | Set `false` to keep vanilla HUD panel backgrounds, chat position, and off-map air panel |
| `ysm.customization.support.enabled` | `false` | Set `true` to scale supply, command, MP, EW, instructor, fire-direction, and artillery auras |
| `ysm.customization.sellable.enabled` | `false` | Set `true` to make all ground units and helicopters manually sellable |

### Divisions & premade decks

Toggle division families, disable premade decks, filter countries/coalitions/units, or resize premade decks under `mods.ysm.patches.ysm.decks.generation.variables.deckGeneration`:

```yaml
      ysm.decks.generation:
        variables:
          deckGeneration:
            modes: [Unlimited, Balanced]         # drop StaticBalanced if you don't use it
            contextGeneration:
              countries: true
              coalitions: true
              allSides: true
              horde: false                       # turn off Zombie Horde divisions
              premadeDecks: true                 # set false (or { countries: false, ... }) for manual divisions only
            includedCoalitions: []               # e.g. [NATO] for NATO-only divisions
            ignoredCoalitions: []                # e.g. [PACT]
            includedCountryIds: []               # e.g. [US, SOV, RFA]
            ignoredCountryIds: []                # e.g. [LUX]
            ignoredDivisionCodes: []             # regexes matching codes like ^ALL_RED$ or STATICBALANCED$
            ignoredUnitPatterns:
              - '^Descriptor_Unit_TUTO_'         # exclude matching units from both divisions and decks
              # - '^Descriptor_Unit_YC_'         # also removes YSM sandbox units from Unlimited divisions
            deckTargetScale: 1.0                 # 0.7 for compact premades, 1.5 for larger ones
            deckMaxCategoryCards: null           # optional hard cap per category (e.g. 20)
            deckVeterancyByMode:
              Unlimited: 3
              Balanced: 1
              StaticBalanced: 1
```

Empty divisions or premade decks left behind by aggressive filters are skipped automatically.

For individual descriptors, put `// YSM-ignore` or `// YSM-force-include` on the declaration line or on a line of its own immediately above it. A trailing comment applies only to that declaration. Use `// YSM-ignore-everything-below` on its own line to skip the rest of the file except for explicitly included entries.

### Compatibility overrides (for mod combos)

Add these under `mods.ysm.patches` when pairing YSM with an overhaul mod:

```yaml
      ysm.decks.generation:
        variables:
          deckGeneration:
            compatibility:
              identityProfile: my_combo # separate deck IDs so vanilla YSM saves stay intact
              excludeStrategicOnly: true # hide Army General-only units
      ysm.sandbox.nuclear-planes:
        enabled: false # skip nukes if the base mod removed their source bomber
```

Run `.\YMB.exe explain --mod ysm` inside `YMB\` to see every toggleable patch and its dependencies.

## 3. Apply and play

Double-click `YMB.exe` (or run from PowerShell inside `YMB\`):

```powershell
.\YMB.exe build --mod ysm           # check & preview in YMB/.ymb/build/output
.\YMB.exe sync --mod ysm --yes      # apply to GameData / CommonData
```

Then run `GenerateMod.bat` in `MySandbox` so WARNO compiles your changes. All multiplayer players must use the same build.

## Update or undo

- **Update while keeping your settings & saved-deck IDs:** back up first, then run from `MySandbox\`:
  ```powershell
  .\Deploy-YSM.exe --preserve-user-data
  ```
- **Undo YSM changes:** from `YMB\`, run `.\YMB.exe recover --mod ysm --yes`.
- **Never delete** `YMB\.ymb\state\` (recovery backups) or `YMB\mods\YSM\config\.ymb\decks\*.store.json` (saved-deck identities). If a build reports a missing, empty, or conflicting store, restore both store files from the same backup.

Need a hand or want to build your own patches? Read the [YMB docs](https://github.com/Yokaiste/YMB/blob/master/docs/README.md) or ask on [Discord](https://discord.gg/VwsfZhuWQq).
