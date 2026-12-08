# Brand

Killjoy stops you using the things you asked it to stop. The brand says so plainly. It was called Mast until December 2026; an iPhone app already had that name.

This page is the source for the name, the mark, the colours and the wording. `design/icons/README.md` covers the icon files and `design/extension/README.md` the layout of the shared web screens.

## The idea

A smiley that has stopped smiling. Everything else about the product is plain: ink on paper, one typeface, flat rows. Colour and decoration belong to the things Killjoy takes away, so they appear in the marketing (the site, the store art) and almost nowhere in the apps.

## Name

- **Killjoy**, capitalised as a name, in sentences and in the interface. The wordmark is lowercase: `killjoy`, Bricolage Grotesque 700, width 88%, tracking -0.035em.
- The command is `killjoy` and the service is `killjoyd`.
- The domain is `killjoy.day`. Identifiers that derive from it are reversed: `day.killjoy.app` (Android), `day.killjoy.native_host` (browser).

## The mark

The Stamp: a filled disc with a sad face knocked out of it. `scripts/icons.mjs` holds the drawing and writes every icon; never edit an icon by hand.

| Form | What it is | Where |
| --- | --- | --- |
| Acid | night disc, sun face, on a sun tile | app icon, store icon, tab icon |
| Mono | one colour, face cut out | status bar, notifications, themed icons, beside the name |
| Toolbar | night disc, paper face, no tile | browser toolbar |

Don't redraw it, outline it, tilt it, add a shadow or put it in another colour pair. Don't draw it smiling as a logo: the smile exists only in the face meter and in the site's opening.

## Colour

### In the apps

| Token | Light | Dark | Used for |
| --- | --- | --- | --- |
| `page` | `#f3ead3` | `#17102b` | the ground: paper by day, night after dark |
| `ink` | `#17102b` | `#f3ead3` | text, usage bars, filled buttons, the selected chip, focus rings, links (underlined) |
| `soft` | `#6f6650` | `#a79fc4` | secondary text, labels, axis marks |
| `line` | `#d3c6a2` | `#3a2f5e` | hairlines, meter tracks, input borders |
| `line-strong` | `#bfb18a` | `#4d4178` | input borders that need to be seen, table heads |
| `wash` | `#e9dfc3` | `#261c44` | quiet fills: unselected bars, past hours, a pressed row |
| `sun` | `#ffd60a` | `#ffd60a` | the face; a rule that is holding; the one thing on a screen that is switched on |
| `sun-soft` | `#fbe98a` | `#4d4212` | a large area that would be too loud in `sun` |
| `pink` | `#c81e64` | `#ff5c9d` | now (the current-time mark, what is blocked at this moment) and stop (errors, removals) |
| `pink-soft` | `#f7d3df` | `#4a1c33` | the ground behind an error |

Rules:

- A screen is ink on the page. Most screens use no other colour.
- `sun` is a fill, never the colour of text on paper. Text on a `sun` fill is `#17102b` in both themes. A rule that is holding is marked with a `sun` fill behind its state word, like a highlighter, not with coloured text.
- `pink` marks one thing per screen. If two things are pink, one of them is wrong.
- There is no separate accent colour. Links are ink and underlined; primary buttons are filled ink with page-coloured text.
- No gradients, shadows or cards, as before. Hierarchy comes from type and spacing.

The names replace the old sea colours: `fog` is now `soft`, `tide` is `ink` (and `tide-soft` is `wash`), `brass` is `sun`, `flare` is `pink`.

### In the marketing

The site, the store art and first-run screens may use the loud set: sun `#ffd60a`, orange `#ff7a1a`, pink `#ff3d8b`, violet `#6a2cff`, cyan `#19c8ff`, lime `#b6f000`, on night `#17102b` or blotter paper `#f3ead3`. The blotter sheet (a perforated grid of stamps over a rainbow wash) is the brand's one illustration. The loud colours show what is being taken away, so a page should lose them as it goes down.

## Type

Bricolage Grotesque throughout, self-hosted. Full width for reading, condensed (width 75 to 88%) for large figures and headings. Forms and receipts on the site may use a typewriter face.

## Wording

Dry and literal. Killjoy says what happened and what happens next, in ordinary full sentences. It is funny only because it is blunt.

- State facts: what is blocked, until when, who set the rule and when.
- Write complete sentences. No fragments for effect, no three-part lists for rhythm, and no closing quip.
- Don't console, encourage or congratulate. No exclamation marks.
- Don't scold either. Killjoy is not angry; it is unmoved.
- The person made the rule. Say "you set this", not "Killjoy decided".
- Use the same words everywhere: rule, limit, block, pass, ask, wait, keeper.

| Where | Write | Not |
| --- | --- | --- |
| Blocked screen | Instagram is blocked until 7:00 am. You set this rule on 3 December. | Not tonight. |
| Limit reached | You have used the 45 minutes you allowed for video today. | Time's up! |
| Notification | 19 minutes of your 3 hours are left today. | Almost there. Make them count. |
| Pass | Using a pass unblocks this for 15 minutes. You have 2 passes left this month. | Sure. It's your pass. |
| Asking | Your request was sent to Sam. Nothing changes until Sam answers. | Fingers crossed. |
| Site | Killjoy blocks the apps and sites you choose, at the times you choose, on every device you own. It is deliberately inconvenient to turn off. | Have a nice day. Or don't. |

## The face meter

On the Today screen a small face shows how much of the day is left. It is the only illustration in the apps.

- It is the same drawing as the Stamp, in the Stamp's colours: an `ink` disc with `sun` features on paper, and a `sun` disc with `#17102b` features on night. Its mouth is a smile when nothing has been used and bends to the Stamp's frown as the limit nearest to running out is used up. The mouth is flat at about two thirds.
- It frowns fully whenever something is blocked at this moment.
- With no limit in force today and nothing blocked, it smiles.
- It is not a button and it does not animate on its own. It changes when the numbers change.

The value comes from the core (`killjoy-view`), not from each interface.
