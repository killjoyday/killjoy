# The catalogue

The catalogue (`crates/killjoy-catalog`) is what makes "limit video to 45 minutes" work without anyone mapping anything. It says which apps and sites belong to which service, which category each service is in, and which sections of a site can be told apart. Devices label what they observe with it; an account's `core/mapping` events add to it and override it (`docs/engine.md`, "Mappings"; `docs/node.md`, "Labels").

It is one file, `crates/killjoy-catalog/data/catalog.json`, compiled into every binary and into the WebAssembly core. Beside it, `data/sources.json` says where each identifier came from; it is not compiled in.

## What a service lists

```json
"spotify": {
  "name": "Spotify",
  "category": "music",
  "android": ["com.spotify.music"],
  "linux": ["com.spotify.Client", "spotify"],
  "windows": ["spotify", "SpotifyAB.SpotifyMusic_zpdnekdrzrea0"],
  "domains": ["open.spotify.com"]
}
```

- **`android`**: package names, as in the app's Play Store address (`play.google.com/store/apps/details?id=…`).
- **`linux`**: app ids as `killjoy-linux` reports them (`docs/linux.md`, "App identity"). A window is named by the desktop file that describes it, so the useful ids are desktop file ids without `.desktop` (`org.kde.krita`, `discord`), Flatpak ids (the address on Flathub, `com.spotify.Client`) and Snap names (`spotify`). A window class is only reported when no desktop file matches it, so classes are listed only where that is likely.
- **`windows`**: app ids as `killjoy-windows` reports them (`docs/windows.md`, "App identity"): a program's executable name in lower case without `.exe` (`steam`, `league of legends`), or a packaged app's family name (`SpotifyAB.SpotifyMusic_zpdnekdrzrea0`). `killjoy-windows` reports a packaged app by its full model id (`…_zpdnekdrzrea0!Spotify`); the catalogue matches the part before `!`.
- **`domains`**: lower-case hosts with no scheme, path or `www.`. A domain covers its subdomains, and the nearest entry wins: `music.amazon.com` is Amazon Music, the rest of `amazon.com` is Amazon.
- An older file may have one `apps` list instead of the three platform lists; it is read the same way.

`sections` and `section_patterns` name parts of a site that people limit on their own (YouTube Shorts, Instagram Reels) and the URL paths that identify them; the browser extension matches them (`docs/browser.md`). `browsers` lists the apps whose activity is labelled by the site in front rather than by the app.

## Categories

Categories are paths. A rule on `games` covers `games/launchers`, and a rule can be written at either level. A service sits in exactly one category, the one most people would put it in; a service a person uses differently (YouTube for work, Discord for a team, Steam only to chat) is theirs to remap with a mapping, and the catalogue does not guess at a "work" or "life" split for them.

Version 1 of the catalogue had `video`, `social`, `messaging`, `news`, `work`, `music`, `games`, `shopping`, `mail`, `navigation` and `essential`. All but `messaging` remain, and every service keeps its old category or moves under it (Reddit to `social/forums`, Slack to `work/chat`), so a rule written against the old names still matches everything it did. `messaging` became `social/messaging`, and the model reads the old name as the new path wherever a rule or a mapping names it (`MOVED_CATEGORIES` in `killjoy-model`'s `rule.rs`). Because messaging now sits under social, a rule on `social` written against version 1 also covers messaging apps.

| Path | Name | What belongs in it |
| --- | --- | --- |
| `video` | Video | Video sites and video players: anything mainly for watching that isn't in a subcategory. |
| `video/streaming` | Streaming | Film and TV services, paid or free. |
| `video/live` | Live streams | Live streaming sites. |
| `music` | Music | Music streaming, radio and song recognition. |
| `podcasts` | Podcasts | Podcast players and directories. |
| `social` | Social | Feeds, stories and short videos from people and accounts you follow. |
| `social/messaging` | Messaging | Chatting with people you know: messengers, SMS and group chats. |
| `social/forums` | Forums | Discussion sites and boards. |
| `dating` | Dating | Dating and hook-up apps. |
| `games` | Games | Games themselves, on phones and computers. |
| `games/launchers` | Launchers and stores | Game stores, launchers, cloud gaming and console companion apps. |
| `news` | News | News sites, news apps, aggregators, feed readers and sports news. |
| `reading` | Reading | Books, audiobooks, comics, fan fiction and long-form writing. |
| `shopping` | Shopping | Online shops, marketplaces and food delivery. |
| `gambling` | Gambling | Betting, casinos, poker and prediction markets. |
| `adult` | Adult | Pornography and adult cam and subscription sites. |
| `ai` | AI | AI assistants and chatbots. |
| `ai/companions` | Companions | Chatbots that play characters or companions. |
| `mail` | Mail | Email. |
| `work` | Work | Tools for work; each service sits in one of the subcategories. |
| `work/chat` | Team chat | Chat built for teams and workplaces. |
| `work/meetings` | Meetings | Video meetings. |
| `work/office` | Office | Documents, spreadsheets, slides, PDFs, file storage and whiteboards. |
| `work/notes` | Notes | Note-taking and personal knowledge apps. |
| `work/tasks` | Tasks and calendars | To-do lists, project trackers and calendars. |
| `work/development` | Development | Code editors, IDEs, code hosting and programming questions. |
| `creative` | Creative | Design, drawing, photo, video, audio, music-making and 3D tools. |
| `navigation` | Maps | Maps, directions and public transport. |
| `travel` | Travel | Rides, flights, hotels and booking. |
| `finance` | Finance | Banking, payments, transfers and budgeting. |
| `finance/trading` | Trading | Share and crypto trading and wallets. |
| `health` | Health | Fitness, sleep, meditation and cycle tracking. |
| `education` | Education | Courses, languages, flashcards, reference and translation. |
| `system` | System | Settings, files, calculators, cameras, keyboards, password managers and other parts of the device. |
| `essential` | Essentials | The phone and the clock: what a lock-out usually lets through. |

Some choices that could have gone either way:

- **YouTube Music** stays part of `youtube` (in `video`), as in version 1; moving it would take it out of rules already written on `video` and on `youtube`.
- **`essential`** is kept small on purpose. Templates allow it during a lock-out, so everything added to it is let through by rules already written. SMS apps are in `social/messaging`, not here.
- **Sports betting and prediction markets** are `gambling`; share and crypto trading is `finance/trading`, apart from banking.
- **Food delivery** is `shopping`.
- **Development tools** are `work/development`; creative tools are `creative`, not `work`, since many people use them outside work.

## Adding to it

1. Add or change the service in `catalog.json`, in the category that fits, with a `name`.
2. Add a source for every identifier to `sources.json`: the Play Store listing for an Android package, the Flathub or Snap Store page for a Flatpak id or Snap name, the distribution's package file list for a desktop file id, a Scoop or winget manifest, the Microsoft Store listing or a vendor's support page for a Windows id, and the site itself for a domain. Say what the source showed (the app's title, the desktop file, where the site redirected).
3. Leave out what you can't confirm. A wrong id is worse than a missing one: it silently fails to match, or matches something else.
4. Run `rcargo test -p killjoy-catalog`. It checks that no identifier is listed under two services, that no domain sits under another service's domain unless it is listed in the test as intended, that every category is in the tree and in the table above, that Android ids are package names and domains are plain lower-case hosts, that every identifier has a source, that everything version 1 said still holds, and that the file stays under its size limit.
5. `crates/killjoy-catalog/tools/recheck.py` fetches every source again and reports any that no longer agree (an app taken off the Play Store, a Flatpak renamed). Run it before a release.

The web dashboard and the browser extension read `catalog.json` at build time, so they follow without changes.
