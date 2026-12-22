# Notices for the CraftLibs team

Problems reported against FontCraft whose cause is in
[craft-libs](https://github.com/storytold/craft-libs). FontCraft doesn't work around them; the fix
belongs there. Remove an entry when FontCraft moves to a craft-libs `rev` that fixes it.

## The scroll bar is too thin to grab

Reported in [#138](https://github.com/storytold/fontcraft/issues/138) (Windows 10, 4K at 150%).

**What happens.** FontCraft keeps its scroll bars at their full width (`ScrollBarRest::Solid`), which
is 6 pt. The area that takes the press is 6 pt wide too, so it needs careful aiming.

**Where.** `scroll_bar_look_of` in `crates/ui-contract/src/style/paint.rs` (at `f21fef9`, which
FontCraft uses):

```rust
ScrollBarKind::Floating => (tokens.size.handle.sm, tokens.stroke.thick), // 6 pt, 2 pt at rest
ScrollBarKind::Docked => (tokens.size.icon.md, tokens.size.icon.md),     // 18 pt, 16 pt compact
```

A collection can take the wide bar, in a lane beside its rows, with `docked_bar(true)`. Plain scroll
areas (`Stack::scroll`) always get the floating one. In FontCraft these are the filters, the details
tabs, Settings and the dialogs. `ScrollBarSize` applies to docked bars only, and raising
`size.handle.sm` would also resize drawing handles and other marks.

**Already under way.** [craft-libs#6816](https://github.com/storytold/craft-libs/pull/6816), for
[craft-libs#6662](https://github.com/storytold/craft-libs/issues/6662), docks the bar of every
collection.

**Suggested.** A docked bar for plain scroll areas, and one app-wide setting that docks every bar; or
at least a wider area that takes the press.

## The dividers between panes flash as the pointer passes

Reported in [#139](https://github.com/storytold/fontcraft/issues/139).

**What happens.** The line between two panes turns into a thick accent line as soon as the pointer
is over it, also when the pointer only crosses it or overshoots the scroll bar beside it.

**Where.** `resize_line_look` in `crates/ui-contract/src/style/paint.rs` sets the accent and the
width for the hovered state, and `Splitter` in `crates/ui-panels/src/docking/splitter.rs` paints
it (at `f21fef9`). An app can't turn it off: `SplitterRest` only
changes the line at rest.

**Suggested.** Highlight the line only while it is dragged, or after the pointer has rested on it
for a moment; or an app setting for this beside `SplitterRest`. The resize pointer already shows
that the line can be dragged.

## A tile the keys are on shows no tooltip

**What happens.** In a tile grid, a tile shows its tooltip only under the pointer. With the keys on
the tile, nothing shows. A font family that needs attention explains why in that tooltip, so a user
who works by keyboard alone sees the word on the tile but not the explanation. A screen reader gets
it from the tile's description.

**Where.** `run` in `crates/ui-contract/src/contract/tooltip.rs` (at `f21fef9`) shows a component's
own tooltip while it has visible focus. A collection's items never have it: the collection is the
focus stop, and its item under the keys has the `LEAD` flag alone. `Tile::parts` reads the same focus
for a tile's actions, so an unselected tile under the keys doesn't show those either.

**Suggested.** While a collection has visible focus, its lead item counts as focused for its tooltip
and its actions.

## Arrow keys can't leave a radio group inside a menu

**What happens.** The Colour menu of a collection or tag shows its swatches as a `RadioGroup` over
the rows Change Colour and New Colour. Down on the last row of swatches, and Up on the first, stay
where they are, so the arrows never reach the rows. Tab does.

**Where.** `RadioGroup::nav` in `crates/ui-widgets/src/choice/radio.rs` (at `f21fef9`) sets the shape
of the group's `Roving` and nothing else. `Roving::hands_back`, which gives a move the group can't make
to the group around it, stays off, and an app can't turn it on.

**Suggested.** A `RadioGroup` in a menu hands back the moves it can't make, or a setter for it.
