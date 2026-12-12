# Basalt's changes to azalea-chat

This is `azalea-chat` from Azalea (MIT, rev 41a9ae6) with these changes, so
text components are read like the vanilla 1.21.11 client shows them:

- `keybind` components become the default key's name (`W`, `Space`,
  `Left Button`...) or, for unknown keybinds, a translatable component of the
  name (`keybind.rs`). Before, they made the whole component fail to parse.
- `selector` components show their pattern; `score` and `nbt` components show
  nothing; `object` components show vanilla's description (`[block/stone]`,
  `[Steve head]`).
- Text components in NBT honour the `type` field and vanilla's order of
  content keys, read `fallback` for translations, and accept `with`
  arguments of every list type (bytes, shorts, longs, floats, doubles,
  strings, lists, compounds).
- Float and double arguments print like Java's `Float/Double.toString`.
