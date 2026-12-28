# What's new in Augur

Augur is in beta, so versions start with 0. Every update raises the last number (0.1.0 → 0.1.1 → 0.1.2 …). The middle number only goes up for a big milestone. Version 1.0 will be the first finished release.

## 0.1.49 (current)
- Stays signed in after PalDuels' redesign, reads its new pages, and says when a page it reads has changed

## 0.1.48
- A bet's profit breakdown opens as a card instead of a tooltip
- Wayne's World joins the chat lines in place of Daffy Duck, and every voice has four times the wordings
- Say clearly when the PalDuels sign-in has expired
- You › Pals stops reshuffling, and a kept roll shows straight away

## 0.1.47
- Show learned model settings without float noise (0.3, not 0.30000000000000004)

## 0.1.46
- Update serde_json for three security advisories
- A time call's odd payout is logged once
- The model learns the home side's edge from real calls
- The stream reader no longer drops a 4 that its comma runs into

## 0.1.45
- A perfect K.O.'s time call is scored, and a won bet's split doesn't count it as pool share

## 0.1.44
- Each win's result splits into its fixed rate, time call and pool share, with time calls valued as the site says
- Live shows the fight just finished straight away, and a time call's wait counts down

## 0.1.43
- Time calls are confirmed: the bot's answer is read where Kick now puts it, and the chat is read live while waiting
- History says whether a time call was on a fixed-rate or a pool-share bet

## 0.1.42
- A data-review skill for deep checks across all of Augur's data
- Auto bet calls the fight's length after each bet and scores it in History, and sits out your own duels under 80%
- The data review reports how Augur's time calls scored
- Today's calls and profit at the top of Live and in the tray, and a Yesterday range in History

## 0.1.41
- Stream reads that can't be right are skipped, the self-tuning stops flipping and syncs its log, and auto bet's daily credits rise to 200,000

## 0.1.40
- Live shows the stream's frame on hover, and the breakdown's "stream ✓" in its headline

## 0.1.39
- A long "can't bet" on Live's auto bet panel wraps cleanly
- The app no longer freezes after reading a hidden side off the stream

## 0.1.38
- Keep the live loop from stalling unnoticed

## 0.1.37
- Zoom the window on Windows when Augur first opens

## 0.1.36
- Keep Live's stream and chat over their boxes on Windows
- Keep You › Pals' cards in step with the reroll panel
- Pages catch up without being opened again

## 0.1.35
- Read the stream's stats panel in its later 27 November layout
- Read the stream's stats panel whichever side its markers are on

## 0.1.34
- Read the stream's stats panel after its 27 November redesign, and every version before it

## 0.1.33
- Show a chance's tenth when it's near an auto bet setting
- Read the stream on every fight, as a check on the reader
- Show a fight's stream frame when you hover "stream ✓"

## 0.1.32
- The stream's player holds its best quality, reloads between duels and shows its lag; a Kick sign-in can no longer look signed out
- Read the stream's stats panel after the overlay's redesign

## 0.1.31
- Live's auto bet panel no longer wraps a word onto a line of its own

## 0.1.30
- The chat stays on the stream's chat when the stream raids another channel
- Hidden stats are read off the stream, which now shows above the chat on Live
- Backups and sync carry the stream's reads and frames, and a backup's call history and auto bets
- Sync shares an hourly snapshot of each computer's store, bringing the stream's frames, duels and tapes across

## 0.1.29
- Your bets counts a bet under Today even when its fight has no clip yet

## 0.1.28
- History counts each call on the day it was fought, not 1 December

## 0.1.27
- The reroll panel reads a maxed stat as 100, and sending a reroll refreshes your pals

## 0.1.26
- Augur's bet on a call is the one auto bet made, the call stands once it's bet, and each call keeps a history of how it changed while picks were open

## 0.1.25
- Test data: the saved box page no longer has real chatter names
- Calls with hidden stats use the owner's box even when they have several of that pal: narrowed by the passives the duel shows, and averaged over the ones it could be

## 0.1.24
- Auto bet can bet on calls with hidden stats from a chance you set (75% by default), at the default stake

## 0.1.23
- Two computers syncing no longer set each other off every minute

## 0.1.22
- Every fight auto bet sits out says why, not just the ones that ran out of time
- Live's chat stays on the stream's chat when the stream raids another channel
- Synced calls keep how they came about, and auto bet waits up to 240s into picks

## 0.1.21
- Auto bet says what held it up when it skips, and Your bets shows the calls it sat out

## 0.1.20
- Auto bet's settings sync between your computers (whether it's on stays on each)

## 0.1.19
- How Augur called it is readable again, and the who's-ahead chart's hit numbers stand out

## 0.1.18
- A call's breakdown says an auto bet once, under Your bet, instead of in a column of its own
- Each call saves its staking settings, and Your bets shows what each staking setup made

## 0.1.17
- Open Augur works again with auto betting on; the Kick chat stops reloading, slow mode doesn't stop bets, and bets confirm more reliably
- Auto betting can arm itself when Augur starts (Settings › Auto bet › Arm when Augur starts)
- Numbers inside rings no longer touch the ring
- Who's ahead: a chart of the fight, hit by hit with hover, live on Live and in each call's breakdown
- Calls are less sure when a pal leans on moves the site doesn't list, and auto betting starts at 65%
- Auto bet doesn't warn while the stream is off air, and its popover card is tidier

## 0.1.16
- Augur can place its bet itself: sign in to Kick in Settings › Auto bet, and it bets once per fight in the stream's chat, with Cancel

## 0.1.15
- Augur can stay open on two computers: each duel counts once, and a call is never stored twice
- The model re-learns from its starting settings after every result, so small chance wins don't pile up and make calls overconfident

## 0.1.14
- Real hit size learns from every real call, a little at a time
- Import and sync fill in what's missing on calls, duels and species already there

## 0.1.13
- Pal box cards line up, and pal art across the app

## 0.1.12
- You › Pals: see what a reroll would do for each of your pals, and reroll from Augur

## 0.1.11
- History lists calls in fight order, even ones synced in later
- No sideways scroll bar under the head to head on Live
- A call's breakdown shows the money on it: Augur's bet and yours, and whether you followed
- The sidebar shows what's coming in, and each launch catches up on missed duels first
- Show each pal's site rank, and add a Pal rank setting that learns from real calls (off to start)
- Title cards show their whole name and description

## 0.1.10
- The main window fills large screens on Windows too

## 0.1.9
- Records on real calls learns from every call, a little at a time
- Installer builds reuse their compiled crates again

## 0.1.8
- Species records get their own weight on real calls, learned once there are 60

## 0.1.7
- Update notes come from the changelog built into the app
- The window reopens at its last size, and nothing bounces when scrolled
- A damaged mark syncs straight away, not at the next result
- The window opens at launch, with a Start in the tray setting
- Installers build about 3x faster (thin LTO)
- Every view fits the window: nothing scrolls but History's lists

## 0.1.6
- The damaged mark syncs, so every computer adds up the money the same

## 0.1.5
- Score the call that was showing when picks closed
- Hidden stats come from the owner's pal box instead of a guess
- Titles: just the closest to unlock, with room for your badges
- Results by algorithm version, and no calls once a fight is over
- A Titles view on You: every title by category
- Moves can count by how hard they really hit (a learnable setting, off to start)
- See how each called duel went and how Augur called it
- Titles: category tabs, one category at a time
- Next up is the fight about to start, even before its pals load
- Calls overwritten after the fight stay out of the money comparison
- Live: built from the duel breakdown's pieces, with Augur's projected race in the breakdown
- Duel breakdown: what swung the call, in one sentence
- Live: a clearer head to head and an HP race whose labels never overlap
- Fix main's build (the live call detail sets damaged)
- CI: Quality on Linux, Clippy in the Windows tests

## 0.1.4
- Windows: sign-in loads and closes, and the tray popover opens above the taskbar
- Tray: one next duel, with faces and long names trimmed cleanly
- Tray: the next duel framed, centred and evenly spaced
- Calls keep coming when the queue has a slot waiting for an opponent
- Log a call the app missed: augur predict --state FILE --save

## 0.1.3
- Kick profile pictures, your real pet and titles, and tidier pal cards
- The model tunes itself from every result, with a switch to set it by hand
- Big numbers fit everywhere
- Learn straight after each result

## 0.1.2
- Update Augur from GitHub releases with Restart to update
- Fix the menu bar icon, show Augur in the Dock, and a rounded popover with Quit
- A You tab while signed in: your balance, predictions, duels, spending and titles
- Your pet and Hall, staking that scales with the chance, and a visual overhaul

## 0.1.1
- Fix the Mac installers missing from releases
- Suggest a stake for each call and track your bets against Augur's
- Sync settings and calls across computers, with backup and import
- Check for new fights at random times within a range
- Don't credit Claude in commits or pull requests
- Offer to import a backup on first launch, and back off harder on rate limits

## 0.1.0
- The first version: calls each PalDuels fight in the tray, with the reasons, five chat voices and the copy button
- History, Pals, Players (pal box and reroll advice), Model and Settings in the main window
- Fetches past duels and fight tapes in the background, and never while a duel is up
- Saves a PalDuels sign-in encrypted: the Keychain on macOS, DPAPI on Windows
