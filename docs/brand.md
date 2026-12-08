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

Don't redraw it, outline it, tilt it, add a shadow or put it in another colour pair. Don't draw it smiling as a logo: the smile exists only in the face meter, the start button and the site's opening.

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

A click on the home page bursts faces from where it landed, and the bursts follow the same slope. In the opening they are many, large, outlined and in every loud colour, with a mood that follows the opening's own as it sours on the scroll; on night they are fewer, in three colours, and sour as they fall; on paper a handful of night faces go from flat to frowning; and in the grey end a single grey Stamp drops to the bottom of the window and lands. Each section names its burst in `data-burst`. Links and buttons don't burst, and nothing happens when the reader has asked for reduced motion. The apps have no equivalent: a blocked screen must not be something to play with.

## Type

Bricolage Grotesque throughout, self-hosted. Full width for reading, condensed (width 75 to 88%) for large figures and headings. Forms and receipts on the site may use a typewriter face.

## Wording

Sardonic and deadpan. Killjoy tells you what happened and is quietly unimpressed. The jokes are welcome; what to avoid is a stop-start rhythm that announces them.

- Say what happened first: what is blocked, until when, how much is left. The dry remark, if there is one, comes after the fact and never replaces it.
- Let sentences run. Join the beats with "and", "so" or "which" instead of stacking three short sentences. One short sentence is fine where it is the whole answer ("Not at first.").
- Don't tack a beat onto the end of a heading or label: "Questions", not "Questions, briefly".
- Don't write in threes for the sound of it.
- Don't console, encourage or congratulate, and no exclamation marks. Killjoy is not angry either; it is unmoved.
- The person made the rule. Say "you set this", not "Killjoy decided".
- A blocked screen and anything else a person has to act on stays literal: what is blocked, until when, and the way out. Save the remarks for notifications, summaries and the site.
- Use the same words everywhere: rule, limit, block, pass, ask, wait, keeper.

| Where | Write | Not |
| --- | --- | --- |
| Blocked screen | YouTube is blocked until 7:00 am. You set this rule on 3 December. | Not tonight. Rules are rules. Go to bed. |
| Notification | Instagram is done for today. It will still be there tomorrow, unfortunately. | Time's up! |
| Notification | You used a pass and have two left this month. Hope it was worth it. | Pass used. Two left. Worth it? |
| Summary | 3h 12m less than last week. Look at you, having a life. | Great job this week! |
| Site | You tell it when to stop you, and it does, however you feel about that at the time. | You tell it when to stop you. It stops you. It does not care. |
| Answer | Can I turn it off? Yes. Later. That is the product. | (this one is fine: it is the whole answer) |

## The face meter

On the Today screen a small face shows how much of the day is left. Apart from the start button's faces, it is the only illustration in the apps.

- It is the same drawing as the Stamp, in the Stamp's colours: an `ink` disc with `sun` features on paper, and a `sun` disc with `#17102b` features on night. Its mouth is a smile when nothing has been used and bends to the Stamp's frown as the limit nearest to running out is used up. The mouth is flat at about two thirds.
- It frowns fully whenever something is blocked at this moment.
- With no limit in force today and nothing blocked, it smiles.
- It is not a button and it does not animate on its own. It changes when the numbers change.

The value comes from the core (`killjoy-view`), not from each interface.

## The start button

Starting a rule that can't be undone at once is the one other place the apps use the loud colours, because it is the moment the person agrees to have the joy taken away. The button (`StartRuleButton` on Android) is night in both themes and takes a 3-second hold:

- While it is held, smiling faces in the loud set pour in where the finger is and bounce about, and a `sun` ring traced round the button's edge from the top centre shows how far through the hold is. The ring finishes where it started, so the gap shows what is left. The number of faces follows the ring, so the button is full when the ring closes.
- In the last quarter the label changes to "Keep holding", the faces crowd and jitter, and the phone ticks, closer together as the end nears.
- When the ring closes the rule starts: everything stops with a `sun` flash and a confirming buzz, every face turns to the Stamp's frown at once, the label says "Rule started", and the faces drain out of the bottom before the rule's page opens.
- Letting go early drops the faces out still smiling, and nothing has happened.
- With animations turned off in the system settings, the ring and the haptics stay and the faces don't appear.

Other holds (using a pass or earned time, removals, abandoning rules) stay the plain ink button with a `sun` fill. A way out of a rule is never decorated.
