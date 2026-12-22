# Notices for the CraftLibs team

Problems reported against FontCraft whose cause is in
[craft-libs](https://github.com/storytold/craft-libs). FontCraft doesn't work around them; the fix
belongs there. Remove an entry when FontCraft moves to a craft-libs `rev` that fixes it.

## The scroll bar is too thin to grab

Reported in [#138](https://github.com/storytold/fontcraft/issues/138) (Windows 10, 4K at 150%).

**What happens.** A scroll area's bar is a 2 pt line at rest and 6 pt under the pointer. The area
that takes the press is 6 pt wide too, so it needs careful aiming.

**Where.** `scroll_bar_look_of` in `crates/ui-contract/src/style/paint.rs` (the same at `bf56f93`,
which FontCraft uses, and at `main` `0cd96b8`):

```rust
ScrollBarKind::Floating => (tokens.size.handle.sm, tokens.stroke.thick), // 6 pt, 2 pt at rest
ScrollBarKind::Docked => (tokens.size.icon.md, tokens.size.icon.md),     // 18 pt, 16 pt compact
```

FontCraft's scroll areas and lists get the floating bar, and an app has no setting for its
thickness: `ScrollBarSize` only applies to docked bars, and `ScrollBarRest::Solid` keeps the bar at
6 pt instead of 2 pt but doesn't make it easier to hit. Raising `size.handle.sm` would also resize
drawing handles and other marks.

**Already under way.** [craft-libs#6662](https://github.com/storytold/craft-libs/issues/6662) and
its open PR [craft-libs#6816](https://github.com/storytold/craft-libs/pull/6816) give a
collection's bar a fixed `size.icon.md` lane beside the rows. That should cover FontCraft's
families, sidebar and glyphs.

**Still needed.** Plain scroll areas (`Stack::scroll`) are laid out by `scroll_geometry` in
`crates/ui-contract/src/contract/body/scroll.rs`, which #6816 doesn't change, so they would keep
the thin bar. In FontCraft these are the filters, the details tabs, Settings and the dialogs.
Suggested: give them a wider bar too, or at least a wider area that takes the press.

## The dividers between panes flash as the pointer passes

Reported in [#139](https://github.com/storytold/fontcraft/issues/139).

**What happens.** The line between two panes turns into a thick accent line as soon as the pointer
is over it, also when the pointer only crosses it or overshoots the scroll bar beside it.

**Where.** `resize_line_look` in `crates/ui-contract/src/style/paint.rs` sets the accent and the
width for the hovered state, and `Splitter` in `crates/ui-panels/src/docking/splitter.rs` paints
it (the same at `bf56f93` and at `main` `0cd96b8`). An app can't turn it off: `SplitterRest` only
changes the line at rest.

**Suggested.** Highlight the line only while it is dragged, or after the pointer has rested on it
for a moment; or an app setting for this beside `SplitterRest`. The resize pointer already shows
that the line can be dragged.
