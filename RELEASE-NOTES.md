# Unreleased

- **Importing a large chat library uses much less memory.**
- **A start with no changes finishes sooner and does not decode every chat again.**

# Armillary 0.2.2

9 January 2027

This release is for Apple silicon Macs. Download `Armillary-0.2.2.dmg` or `Armillary-0.2.2.app.zip` from the [v0.2.2 release](https://github.com/draarivpatel-ui/armillary/releases/tag/v0.2.2). The app is unsigned and not notarized. See [Install](README.md#install) for the first time you open it.

## What changed since 0.2.1

- **The Almanac date filter shows a long range in full.** Before, the end of a range such as Dec 28, 2026 to Jan 2, 2027 was cut off.
- **A long title of taken back turns ends more cleanly.** It now mostly stops at a space or a slash instead of inside a word.
- **The search index keeps refreshing** after a fault inside the app while the archive was in use. Before, it could stop until the next start.

# Armillary 0.2.1

8 January 2027

This release is for Apple silicon Macs. Download `Armillary-0.2.1.dmg` or `Armillary-0.2.1.app.zip` from the [v0.2.1 release](https://github.com/draarivpatel-ui/armillary/releases/tag/v0.2.1). The app is unsigned and not notarized. See [Install](README.md#install) for the first time you open it.

## What changed since 0.2.0

- **Narrow Almanac windows keep the date picker beside the other filters.** Session details use the width under the status mark, and the token table no longer needs scrolling sideways. Long model names wrap.
- **The Folio export note stays with the export controls.** A right click outside an open long title folds it again.

# Armillary 0.2.0

7 January 2027

This release is for Apple silicon Macs. Download `Armillary-0.2.0.dmg` or `Armillary-0.2.0.app.zip` from the [v0.2.0 release](https://github.com/draarivpatel-ui/armillary/releases/tag/v0.2.0). The app is unsigned and not notarized. See [Install](README.md#install) for the first time you open it.

## What changed since 0.1.16

- The Field Guide can import ChatGPT and Claude conversations from a ZIP or JSON file. A later export adds new messages only if the saved part still matches. If an earlier message changed, Armillary keeps the first copy and tells you how many chats changed.
- **Every view starts with its title alone.** The small labels above the titles and the helper lines under them are gone.
- **The Field Guide buttons stay at the right edge when they move below the title.** More counts of one now use singular words.

# Armillary 0.1.16

6 January 2027

This release is for Apple silicon Macs. Download `Armillary-0.1.16.dmg` or `Armillary-0.1.16.app.zip` from the [v0.1.16 release](https://github.com/draarivpatel-ui/armillary/releases/tag/v0.1.16). The app is unsigned and not notarized. See [Install](README.md#install) for the first time you open it.

## What changed since 0.1.15

- When no agent is seen and the live view is empty, Armillary checks old chats less often. A finished chat from an agent it cannot see, for example in a container, can take up to ten seconds to appear, or never appear in the live view if it syncs just before the 15-minute window ends.
- The live view loads a few chat titles at a time, and reloads one only when its chat changes.
- While one chat is busy, Armillary no longer rereads your finished main Claude Code and Codex chats. Side chats, copies, other agents and moved Claude or Codex folders are read as before.

# Armillary 0.1.15

5 January 2027

This release is for Apple silicon Macs. Download `Armillary-0.1.15.dmg` or `Armillary-0.1.15.app.zip` from the [v0.1.15 release](https://github.com/draarivpatel-ui/armillary/releases/tag/v0.1.15). The app is unsigned and not notarized. See [Install](README.md#install) for the first time you open it.

## What changed since 0.1.14

- **A finished Codex chat in an open window now reads idle within a few seconds** with Codex 0.102.0 or 0.180.0. With 0.50.0 to 0.99.0 it can still show as working for two minutes, unless you broke the turn off.
- **When a Codex helper finishes, its window can show the chat that started it again**, if both are in one folder.
- **A stopped `codex exec` no longer looks busy because of a run in another folder**, or of a run in a subfolder that has its own chat.
- **Long unbroken words wrap inside the Folio paper and its contents.**
- **A long Folio title shows three lines.** Click it or Tab to it to read it all. Screen readers and exports keep the whole title.
- **On The Orrery, The Almanac, Field Guide, Switchboard and Launchpad, the figures beside the title move to their own row** when text is large or the window is narrow.

# Armillary 0.1.14

4 January 2027

This release is for Apple silicon Macs. Download `Armillary-0.1.14.dmg` or `Armillary-0.1.14.app.zip` from the [v0.1.14 release](https://github.com/draarivpatel-ui/armillary/releases/tag/v0.1.14). The app is unsigned and not notarized. See [Install](README.md#install) for the first time you open it.

## What changed since 0.1.13

- **A Claude permission prompt now shows as needs you.** Armillary reads Claude Code's small status files, which say which chat a process has and whether it is busy, idle or waiting. If you said yes in an earlier version, replay the first run and choose Continue to get this and the next point.
- **Claude subagents show beside their open chat.** A subagent leaves when it has answered. One that was stopped or hit an error can show as working for up to two minutes. One that writes nothing for two minutes leaves until it writes again.
- **A Codex turn can stay in the live view after you close its window.** This happens when Armillary can still match it to the Codex background server. With Codex 0.180.0, a killed `codex exec` shows as done when no Codex window is open in its folder, and as idle after two quiet minutes when one was already open there. While another `codex exec` works in that folder, or beside a window started with `codex resume --last`, the killed one can still show as working for up to 15 minutes.
- **A quiet Codex chat can now show as unknown.** A finished chat in an open window can still show as working for up to two minutes. A step waiting for its result shows as unknown after two quiet minutes, though a question Codex asks you with choices shows as idle. A turn with no step waiting counts as working for up to 15 minutes in the window where it ran, even if it was cut off. After that it shows as unknown. With only the background server left, it can show as unknown after two minutes and leave the view after 15.
- **Some cases are still uncertain.** With several Codex chats in one folder the live view can miss a quiet one or show the wrong one after a window closes. After the computer's clock was set back a chat can show as unknown, and a quiet Codex chat without a window can still be called done or leave the view.
- **Unchanged chats are not read again at every look.** This holds for up to 20,000 chat files.
- **The first run and a busy archive behave better.** Not now also stops the first look at your agents. Title lookups no longer hold up the window. On a small screen both buttons stay in sight, and a sentence in the Almanac is no longer cut off.
- **Less text is cut off or pushed out of the window.** A very long title in the Folio now wraps, folder paths in the full first run list can be read to the end, and a very long project name in Search no longer hides the title and the hit count.

# Armillary 0.1.13

3 January 2027

This release is for Apple silicon Macs. Download `Armillary-0.1.13.dmg` or `Armillary-0.1.13.app.zip` from the [v0.1.13 release](https://github.com/draarivpatel-ui/armillary/releases/tag/v0.1.13). The app is unsigned and not notarized. See [Install](README.md#install) for the first time you open it.

## What changed since 0.1.12

- **Aider can read project history.** Armillary looks only for `.aider.chat.history.md` in projects already named by imported chats. The Field Guide lets you turn this on or off. Turning it off leaves chats already copied in the archive. A renamed project can keep its old entry without adding a copy. Two projects that still exist stay separate.
- **A shorter Aider history no longer cuts off an archived chat.** If you go on from an earlier point with different words, you see both versions, each with the part they share. If the file ends in the middle of a new chat's first line, that line comes in with a later import.
- An Aider chat that an older version copied from `~/.aider` or one of its subfolders can appear twice after the update, and the Almanac then counts the tokens shared by both entries twice. Removing the older entry leaves the newer one in place.
- **Pi joins the history list.** A fork can link to a parent imported later. If the parent file has an unusual name and disappears, the link can disappear too, even if the parent is still in the archive. A change of label or setting alone does not make a new chat. Unsupported parts get a notice. Armillary leaves out thinking blocks and the picture data in Pi's own image blocks, even inside tool results. A picture a tool saved in another form can stay.
- **Moved agent folders are checked alongside the usual ones.** Armillary skips copies when the messages match. An OpenCode or Kilo chat that an older version read before you moved its folder can appear twice. A chat continued after the move appears whole beside its old entry. Moving back or between custom folders can bring back duplicates or removed chats. A removed Goose chat can return from a copied folder.
- **Aider project files and your login shell need a new yes.** Pi's chats and folders named in an agent's own settings are covered by the consent you already gave. To include Aider project files alone, use the Field Guide. To let Armillary ask your login shell where agents keep their folders when launched from the Dock or Finder, replay the first run and choose Continue. This runs the shell's startup files. Continue also turns on reading Aider's project files, even if you turned it off before.
- **The number shown after an import counts each stored chat once.** Removing a chat or a saved copy now keeps it out when its file changes. A Taken back entry removed separately stays out even if you later remove the original chat. Files that could not be read to the end are left out of that import's counts.
- **Very large HTML exports finish sooner, with the longest measured window pause down from 33.9 seconds to 1.3 seconds in one 50,000-message test.** Armillary builds the same self-contained page in small pieces. A large export can still pause the window inside one piece or the final join.
- **An export from a chat you have left does not use the new chat's save answer.** Moving to another chat cancels the old export before the save panel, and an old chat's written or cancelled result does not appear in the new one.
- **Exports recognise more secrets.** With Redact on, exports hide more passwords, tokens and keys, including some in JSON, command lines and fields such as `DB_PASSWORD`. Redact can miss secrets or hide ordinary text. The last line of a redacted Markdown file counts the marks in the file. Read the file before sharing it.
- **The Almanac counts token use by agent.** It includes all chats that match your filters, even those beyond the end of the list. If either input or output is missing, the chat is left out of the totals with a notice. A running count that falls or has no clear order stays unknown, even in older archives. Aider counts are approximate. Amp counts from readers before 1.2.0 are unknown.
- **A shared Claude answer counts once across the archive.** Armillary prefers the parent chat. If there is no known parent, it prefers the chat whose full history starts the other, otherwise the one that started first. This happens before filtering, so a filtered total can be lower than the count on a chat's own page. If a resumed chat may have inherited the original model name, its new tokens appear under Model unknown.
- **If you continue a chat after moving its folder, the Almanac counts both entries, so the older part counts twice.** A chat that appears twice for another reason counts twice too. Claude Code answers are the exception.
- **Child chats can include their parent's tokens.** If one chat starts another or you branch from it, the Almanac leaves out the child when its count could include the parent's share. Claude Code and Gemini CLI child chats count their own records once this version has read them again. Messages Claude Code copied from another chat do not count again. Qwen forks can show tokens in the Folio but are left out of Almanac totals.
- **Text that Claude Code added itself is shown as system text, not as yours.** Slash commands and text you typed or pasted stay under your name. When Claude Code does not mark its own text, Armillary recognises only the exact format of local command output. Generated or renamed titles and the answering model are read.
- **Gemini CLI machine context no longer hides typed text.** Only the exact session-context block and the exact final recovery notice seen in real files are system rows. A picture or any other part beside machine-shaped text keeps the whole row the person's.
- **A Codex rewind stays in one conversation.** Undone turns appear in Taken back. Armillary compares the original words before checking whether Codex hid a citation or a plan in an answer. A plan with no separate entry stays visible. Identical copies of a continuation are read once, even when one is compressed. If copies disagree, Armillary keeps the first reading and names the conflicting file. Open Interpreter does not say where a rewind continues, so a conflicting continuation is refused with a note.
- **OpenCode and Kilo keep more of their own history.** Failure reasons, migration history, tool output, compaction order and proven fork links survive import. Zero or negative times count as missing; old OpenCode v1 files without times fall back to the session start.
- **Taken-back rows without visible content are not deleted into nothing.** Unreadable extra files with Qwen titles or usage leave one import note and do not stop the chat. Crush reports only how many listed projects are outside the allowed folders, never their paths.
- **A damaged history file gets a note while other chats keep importing.** For a Codex continuation with a readable header, Armillary keeps the records before the first damaged line and names the file. If a continuation alone or the combined history exceeds 64 MiB, Armillary leaves a stored chat unchanged and skips a chat it has not yet stored.
- **After one internal error you can still read the archive without a restart.**
- **History is read once more after this update.** Every history adapter's version is higher than in 0.1.12, so unchanged agent files are read again once with the repaired readers. An archive written by 0.1.11 or 0.1.12 opens in place.

# Armillary 0.1.12: release notes

The 0.1.12 changes are included here. See [Releases](https://github.com/draarivpatel-ui/armillary/releases) for published downloads.

macOS only. The build produces an unsigned `Armillary.app` (about 19 MB). It is not signed with an Apple Developer ID and not notarized, so macOS needs the one-time "Open Anyway" step described in README.md.

## What changed since 0.1.11

### Live view

- **Agents started through npm are recognized by their package, not by a script name.** A Node, Bun or Deno process counts as Claude Code or Codex CLI when its script is inside the agent's own npm package, npm's exec process names that exact package, or a packaged native helper is inside it. A numeric versioned Claude binary in its native install folder counts, too. A file in your own project only called `cli.js` or `codex.js` never counts.
- **A chat resumed through npx is shown as idle, not as done.** npm's own process no longer hides the agent that it started.
- **A search that Claude runs from its own program is not a second Claude.** It could show a finished chat as running, even one from days ago.
- **An agent started through `node --inspect` or `node --inspect-brk` is recognized.**
- **Installing, updating or viewing an agent's npm package is not shown as a running agent.**
- **A removed chat that still runs stays in the Orrery as "Removed chat".** Its old title, project and counts are not shown.

### Removed chats

- **A removed chat leaves the archive file, too.** Remove from archive took the chat out of every list and out of search, but words of it could stay in unused parts of the file and in old parts of the search index. Now Armillary writes the file anew in the background after a removal. You can go on reading meanwhile. Chats that 0.1.11 removed are cleaned out at the first start. It needs free disk space of a bit more than twice the archive's size; with less, it tries again at a later start. The session id and the path of the agent's file are kept.
- **A link to a removed chat says that it was removed.** It no longer says that the session is not in the archive yet.

### Updating

- An archive written by 0.1.9, 0.1.10 or 0.1.11 opens in place and stays at archive version 5. Quit Armillary, replace the app in Applications and open it.
- Known limit: an agent that you run with node from a folder of its own source code, not from an installed package, is not recognized.

# Armillary 0.1.11: release notes

Version from `app/src-tauri/tauri.conf.json` (`version` 0.1.11, bundle identifier `com.armillary.app`, product name "Armillary"). This is an early release: builds are unsigned, and macOS downloads are available as `Armillary-0.1.11.dmg` and `Armillary-0.1.11.app.zip` from the [v0.1.11 release](https://github.com/draarivpatel-ui/armillary/releases/tag/v0.1.11).

macOS only. The build produces an unsigned `Armillary.app` (about 19 MB). It is not signed with an Apple Developer ID and not notarized, so macOS needs the one-time "Open Anyway" step described in README.md.

## What changed since 0.1.10

### Reading, search and export

- **The Folio exports a session as Markdown or HTML.** The macOS save panel chooses the file. Cancelling writes nothing, a finished write replaces the chosen file whole, and a failure leaves no half-written temporary file. The whole session is exported, also beyond the first 20,000 messages the Folio shows. Redact private details is on by default and masks recognized paths, email addresses, tokens and keys. It is a safety pass, not a guarantee that every secret is found. The HTML file is self-contained, has no script, and carries a restrictive content security policy (#135).
- **Sessions can be pinned.** Pin one from the Almanac, a search result group or the Folio. The Almanac can show pinned sessions alone. Pins survive a restart and ordinary reimports, growth, file replacement and renumbering. A saved branch copy can keep a pin of its own, and a pin returns to the session when that copy joins it. Delete archive and reset clears pins (#136).
- **Quoted words search as a phrase.** Text inside double quotes keeps its order, so `"eclipse needle"` does not match a sentence with needle first and eclipse later. Doubled quotes mean one quote, and punctuation or words such as OR stay literal (#132).
- **Search works inside Chinese, Japanese and other wordless scripts.** Han characters, kana, Thai, Lao, Khmer and Burmese letters are indexed character by character, so a word inside a sentence can be found. Halfwidth and fullwidth kana stay distinct. An archive written before this version keeps opening at archive version 5 and is reindexed in small background steps (#132).

### Live view and archive repairs

- **A running agent keeps its quiet chat visible in the Orrery.** The process scan now reads the working folder, start time and command line of your own agent processes. The exact project folder matches first, a parent folder counts only when no chat has the exact one, and a helper process of the same agent in the same folder is not a second chat. A process that started after a chat's last message belongs to that chat only when its command line says so. After `/clear` the old chat stays listed as idle until the new one has its first message. A resume list without a choice says nothing. Agents running as `codex.js` or `cli.js` are not recognized by that name (#138). When an agent gives no title of its own, the selected session uses the same first-prompt title as the Almanac.
- **A message removed or rewritten in Goose, Crush or Hermes stays archived.** The old wording moves into a Taken back session beside the conversation, search still finds it, and the chat goes on. A message that comes back with the same or more words returns to the conversation. If it comes back shorter or different, the old wording stays in Taken back and the new one is in the conversation (#137). Words that the agent changes in place, in the same database row, are not kept.
- **One chat can be removed from the archive.** The Folio's Remove from archive first asks one clear question. The chat goes with its messages, title, search entries, statistics, pins and its Taken back part. Forks and subagent sessions stay as their own documents. The agent's own file is not touched, but Armillary does not read that chat in again; only its id is kept. Copies of the archive moved aside earlier are not touched. Going back to the removed chat later says it is not in the archive yet. Released 0.1.10 can open the archive but does not know the removal and can read the chat in again; the next start of 0.1.11 removes it again (#139).

### Orrery and framework

- **Crowded Orrery names shrink instead of colliding.** Long project names are measured once, shortened with an ellipsis until neighbours clear each other, and hidden only when even the shortest form cannot fit. Hovering the sun or plaque shows the full name. The plaque belongs to the sun's hit area, and the sun itself wins when a name overlaps it (#134).
- **The app framework is current.** Tauri moves to 2.13, including its repaired glib chain. This is maintenance work and asks nothing of the person using the app (#131).

### Updating

- An archive written by 0.1.9 or 0.1.10 opens in place and stays at archive version 5. Quit Armillary, replace the app in Applications and open it.
- Pins are stored in a small additional table. Released 0.1.9 and 0.1.10 do not know that table, but it does not make the archive unopenable to them. Those versions do not show pins.
- Better not go back to 0.1.9 or 0.1.10 for wordless-script search. The archive still opens, but rows already reindexed for character search are not read in the same way by the older search, so some Chinese or Japanese hits can disappear until you return to 0.1.11.

# Armillary 0.1.10: release notes

Version from `app/src-tauri/tauri.conf.json` (`version` 0.1.10, bundle identifier `com.armillary.app`, product name "Armillary"). This is an early release: builds are unsigned, and macOS downloads are available as `Armillary-0.1.10.dmg` and `Armillary-0.1.10.app.zip` from the [v0.1.10 release](https://github.com/draarivpatel-ui/armillary/releases/tag/v0.1.10).

macOS only. The build produces an unsigned `Armillary.app` (about 19 MB). It is not signed with an Apple Developer ID and not notarized, so macOS needs the one-time "Open Anyway" step described in README.md.

## What changed since 0.1.9

### Reading and drawing repairs

- **A session with only tool activity can be read and searched in the Folio.** Such a session has no ordinary prompt or reply blocks. Its tool notes now stay in sequence when the Marginalia presentation is off, and Find scrolls to the active match inside the note instead of losing it (#121).
- **Diffs keep comment lines and plus signs in the right shape.** A removed SQL comment such as `-- rule` is shown as a removed source line, not as a file header. An added source line beginning with two plus signs keeps its colour and line count. Lines after a finished hunk and the marker for a missing final newline are counted correctly (#126).
- **The Orrery measures project names instead of guessing their width.** Layout, collision checks and drawing now use the same measured plaque width, in the font and letter spacing the Orrery draws. Wide Chinese, Japanese, Korean and emoji characters are counted as wide, narrow letters are not given too much room, and names are measured again when fonts finish loading without moving the suns (#127).

### Archive protection

- **A conflicting rewrite cannot silently replace a chat that another live copy still has.** When two files hold the same chat and one is rewritten in place with the same number of messages or fewer, but a message before the tail now says something else, Armillary keeps the stored words and refuses the conflicting sequence. The Field Guide names the conflict. A final message that is still being written can still grow, and a complete reread by a newer reader can still put the same messages in another order (#129).

### Also

- Two speed tests now time their short and long inputs in the same way, so a busy runner is less likely to turn an unchanged test red. Test code only (#128).
- Thanks to @blanketstudios for the Folio and Orrery repairs (#121, #126 and #127), and to @AKSHAYKUMAR1505 for the archive protection (#129).

### Updating

An archive written by 0.1.9 opens in place and stays at archive version 5. Quit Armillary, replace the app in Applications and open it.

- **No reimport is needed for these repairs.** The Folio and Orrery fixes are in the interface, and the archive protection applies to files read after the update.
- **Better not go back to 0.1.9 after 0.1.10 has refused a conflicting rewrite.** The archive opens, but 0.1.9 does not know the new protection and can accept the rewritten copy when it reads the file again.

## What changed in 0.1.9

### More of your history comes in

- **Kimi Code: sessions of the current versions come in,** with the replies, tool calls, results, times and tokens. 0.1.8 refused them. Sessions of Kimi Code up to 0.23 were left out without a word and come in too. A fork and the session it came from are two sessions now (#96).
- **Goose: chats from editors, schedules, the terminal and messengers come in,** with attached files and errors. Commands saved by `goose term` can include secrets typed on the command line. Notes that Goose writes only for the model are system notes, not your turns (#123).
- **Kilo Code 7: its database is read.** Kilo Code keeps its chats there since version 7. The task folders of older versions are read as before (#109).
- **Codex CLI: archived and compressed chats are read,** and so are forks in the newer file format, which holds only the fork's own messages. The part they share with the first chat is shown before them. When the first chat is gone, the fork still comes in. Web searches, image prompts and older shell calls are shown (#109, #123).
- **Open Interpreter: archived, compressed and forked threads are read,** and threads in the newer format. You now see what a command or a tool answered, and web searches, image prompts and older shell calls. A thread that another one started is a session of its own (#105, #109, #123).
- **Gemini CLI: the chats of subagents are read,** each linked to the session that started it. Messages that versions 0.44 to 0.63 wrote only in an entry with the whole chat come in as well. In a long chat, the copies that Gemini CLI makes after a summary are left out (#105, #111).
- **Gemini CLI and Qwen Code: turns that were taken back are kept apart.** When you went back to an earlier message, the old turns still stood in the conversation. Now they are in a session next to it, named "Taken back: " and your first line. You can read and search them. Their tokens count there and no longer in the conversation. Archived chats of Qwen Code are read (#105, #123).
- **Continue: the answers of tools are shown** in sessions of its terminal version, and a tool that failed is marked (#105).
- **Crush: shell commands you ran yourself are shown, with what they printed,** and so are the reports of subagents. Messages of the same second stand in the right order. A failed answer says why, an attached file is shown, and a prompt that Crush wrote itself is a system note (#113, #123).
- **Hermes: a tool call has its name, its input and its answer.** Before, it was "unknown" and the answer was loose text. Copies that Hermes makes in a long chat are shown once (#110).
- **OpenCode: commands you ran with `!` are shown, with what they printed,** and a failed answer says why. A fork names the session it came from (#106, #123).
- **Roo Code: every message has the time Roo Code wrote for it,** and a task starts at its real start (#123).
- **Cline: a continued task is one entry again.** 0.1.8 could keep the old task as a saved copy next to the session that continues it, and Search showed the same words twice. Such copies are joined when Armillary starts, also when Cline's files are gone (#99, #104).
- **Search finds numbers in Codex tool calls as they were written.** `19.90` was stored as `19.9`, and a long id became another number (#101).

### Faster with a big archive

Measured in the app on a MacBook Air with 8 GB, with an invented archive of 5,000 sessions and 1,012,766 messages (2.9 GB). Medians of five runs each, the two versions in turn.

| | 0.1.8 | 0.1.9 |
|---|---|---|
| Almanac, until the first sessions show | 32.5 to 71.2 s | 0.9 s |
| Almanac, until all sessions are there | 32.5 to 71.2 s | 4.1 to 5.2 s |
| Search while typing, "error" | 7.9 s | 0.4 s |
| Search while typing, "config parser" | 13.6 s | 0.2 s |
| Search while typing, "error in the build" | 31.9 s | 0.4 s |
| Search while typing, "the" | 8.3 s | under 0.1 s |
| A session of 20,000 messages, first page | 0.4 s | 0.3 s |
| A session of 20,000 messages, all of it | 24.2 s | 3.5 s |

The search times run from the last letter to the results on the page. The windows were hidden, so the drawing on the screen is not in the times. The page also needs less memory: for the long session about 543 MB, before about 1,389 MB (#102, #107, #108).

In a test with 3,000 invented Claude Code and Codex sessions and 222,225 messages, the first import took 24.3 s instead of 27.6 s. A later start with nothing changed took 6.0 to 6.2 s instead of 8.8 s. In the measurements of #93, the first import of 3,000 Cline tasks took 4.8 s instead of 8.1 s.

### Also new

- When the database of Crush, Hermes, Goose, OpenCode or Kilo Code gets smaller or is replaced, each chat is decided on its own. The chats that fit come in, also when the whole database was refused before. A chat that no longer fits stays as it is stored (#120).
- The Almanac shows the newest 200 sessions first and says "200 sessions loaded" until the older ones are there (#102).
- When a search has more than 200,000 matches, they are not ranked any more. The newest sessions come first, and the page says so (#107).
- In a session without any text, the notes can be found in the Folio (#96).
- T3 Code is in the demo too (#114), and there is a page for people who want to help, [CONTRIBUTING.md](CONTRIBUTING.md) (#115).
- Two groups of tests no longer depend on the computer they run on (#112).
- Thanks to @blanketstudios, who repaired the type checks of two test suites (#95), a test of the Orrery that failed on Windows (#98), and the web runner's missing type checks (#119).

### Updating

An archive from 0.1.3 or later opens as it is and stays at version 5. Quit Armillary, replace the app in Applications and open it.

- **The first start takes longer, once.** Before the window opens, Armillary builds two indexes in the archive. With 3,000 sessions and 222,225 messages the window was there after 0.8 seconds in a test, and the import behind it was done after 9.0 seconds, almost the same as the 8.8 seconds of 0.1.8. With 5,000 sessions and a million messages the window was there after 10.4 seconds, and until then only the icon in the Dock shows that Armillary is starting. So wait a moment and do not quit it. The archive grows by about 3 percent. The words for Search are then built again in the background, about one and a half minutes for a million messages, and you can use the app meanwhile. The indexes need more than 1 GB of free disk space. With less, the archive opens without them and the next start tries again.
- **Keep the agents' files until the first import is done.** Sessions of the agents above are read again from their files, and that is how the missing messages come in. A session whose file is gone stays as 0.1.8 stored it. In a test with all files gone, every word that 0.1.8 had was still found.
- **If you use Gemini CLI, Qwen Code or Hermes:** a conversation can get shorter, because turns that were taken back move to an entry of their own.
- **If you use Cline:** entries called "Saved copy of" can disappear, when the session has everything they had.
- **If you use Crush, Hermes, Goose, OpenCode or Kilo Code and have deleted sessions there, restored a backup or moved to another Mac:** the chats that still fit come in. Read the first of the known limits for the one case that can stay out.
- **Better not go back to 0.1.8.** See Known limits.

## What changed in 0.1.8

- **When two files of a Cline, Roo Code, Kilo Code or Continue session disagree, both versions are kept.** 0.1.7 kept the one it had imported first and refused the other. Now one is the session, and a copy that has words of its own is next to it as "Saved copy of", followed by the title. Search finds both, whichever file was read first. A copy that has nothing of its own is not shown twice (#91).
- **A longer Cline session takes the place of the old task it continues.** 0.1.7 refused it when it had already imported the task (#91).
- **An empty Cline session does not hide the old task** any more (#91).
- **Going back to an earlier message in Cline keeps what the old task still has,** in a saved copy (#91).
- **The Field Guide names a refused file at every import until Armillary can import it or it is gone.** It also names a file that an agent replaced or cut short and that did not come in (#91).

**Updating.** An archive from 0.1.3 or later opens as it is and stays at version 5. Files that 0.1.7 refused can come in at the first import, which then takes longer when there are many of them. You can see new entries called "Saved copy of". The notice about such a file goes away when the file comes in, which can take one more import. A notice can also be new: 0.1.7 refused a file that an agent had replaced or cut short without telling you, and 0.1.8 names it. The update did not cause the conflict. For 0.1.7 or older on the same archive afterwards, see Known limits.

## What changed in 0.1.7

- **The window does not freeze with thousands of sessions.** To see which sessions are running, Armillary looked for all agents again for each Claude Code and Codex history file, also for old ones. In a test with 3,300 files the window stood still for about a minute after the start, the app did not quit in that time, and one processor core stayed busy. Now it looks once for all files, and the same app quits at once.
- **A longer copy of a session keeps its last replies.** When a history folder of Continue, Cline, Roo Code or Kilo Code held two files of one session, for example a task and a backup of it, Armillary read only the first one it found. If that was the shorter one, the last replies were missing in the Folio and in Search. Now all copies are compared and the longer one is used when both agree up to there. The missing replies come in at the first import after the update (#89).
- **Messages that an older version lost can come back.** 0.1.5 could take messages out of the archive when an agent wrote its history file again, and 0.1.6 did not always repair that. This version notices when an older one has changed the archive, and reads the other files of those sessions again. They come back when the rewritten file holds just the first messages, nothing new after them, and another history file of the same agent still has the rest (#87).
- **The Field Guide names a copy that was refused.** When two files of one session hold different messages at the same place, Armillary keeps what it has and refuses the other file. The Field Guide now says "Not updated, conflicting messages in" and the file's name, until the files agree or the refused one is gone. The short list shows at least one notice of each kind, and a button shows all of them (#87, #89).
- **History files with a byte order mark are read.** Some programs put this hidden mark at the start of a text file. Such a Claude Code file was refused as damaged, a Cline, Roo Code or Kilo Code task was missing without a word, and an Aider history lost its first session (#89).
- **A session that waits for you stays visible** when the agent of the project around it quits. This works as long as nothing else in that project, or above it, was written since the last look (#87).
- **Arrow Down goes from the search box to the results.** Arrow Up on the first result goes back to the box with your words still in it. Thanks to @Lazorisnotgood (#85, #86).
- **The arrow keys move across months in the Almanac calendar.** In the date range, the calendar follows from the last day of a month to the first day of the next one, and also across a year. Thanks to @sogav21 (#88).
- **Search shows the word that matched in a long tool result,** also when you search with quotation marks or the word has an accent. A search for a single letter no longer stops at that letter inside a longer word (#89).
- **A search result stays in view in a long session** while the Folio loads the later pages, unless you have scrolled away (#87).
- **The disk check cleans up after itself.** The 4 MB file that tests for a full disk could stay when the app was killed in that moment, and could later make a full disk look like another problem. A leftover file is removed at a start once it is an hour old, and by Delete archive and reset (#87).
- **Import counts a session once** when several files hold it (#89).

**Updating.** An archive from 0.1.3 or later opens as it is and stays at version 5. There is no extra long import: as at every start, Armillary reads the history files again, and in the test with 3,000 sessions that took 3 seconds with 0.1.6 and with 0.1.7. Two things can be new after the first import: messages that were missing before, and a notice about a conflicting copy that 0.1.6 had refused, or not read, without telling you. Nothing new is wrong with that session. For 0.1.6 or 0.1.5 on the same archive afterwards, see Known limits.

## What changed in 0.1.6

- **Messages can come back from another copy of a session.** An agent can write its history file again and keep only the first messages. Armillary could then take the later ones out of the archive and the search, also when another history file still had them. Now it reads that file again in the same import and brings them back, in their order and with their tokens. This needs another history file of the same agent, in a folder that Armillary reads, that holds the same session, and the rewritten file must have nothing new after the messages it kept. A loss from before the update is repaired at the first import on the same terms. The first file keeps the session. A new message it writes later takes the place of the recovered message there, which then leaves the archive and the search. Recovered messages after that place stay, so the session can show messages from both files. Thanks to @AKSHAYKUMAR1505 (#63).
- **A full disk does not cost you the archive.** When there was no space left to open the archive, Armillary could say that the file was in use, and offered to move it aside and start with an empty one. Now it asks you to free up space, and **Try again** opens the same archive. The file stays where it is.
- **A session that waits for you is not hidden by another project.** With one project inside another, the running agent of the inner project could be counted for the outer one. The inner session was then missing in the Orrery, also when it waited for your answer. The inner project now comes first.
- **A search result opens at the right place.** The Folio goes to the part of the message that has the match, also when that is a note in the margin or the last message of a long session. It goes to the start of that part, so a match far down in a long text can still be below the screen.
- **A failed search has a button.** **Try again** repeats the search with the same words and filters. Thanks to @manojLuffy (#81).
- **Search results keep their columns with Reduce Motion.** With this macOS setting on, the parts of each result had moved one column to the left.
- **Search shows the words around a match again.** A hidden control character (NUL) in a tool result could cut them off. An archive from an older version is updated in the background after the start, and you can use it meanwhile.

## What changed in 0.1.5

- **Search finds the first word of a line in tool commands.** In a command with several lines, and in the result of a tool, the first word of every line but the first could not be found. An archive from an older version is updated in the background after the start. You can use it meanwhile, new messages are imported first, and the update goes on at the next start when you quit in between.
- **Every session in Cline's database is imported.** Only the first one came in. The others are added at the next import. Rows without a usable id are left out, and the Field Guide says how many.
- **A damaged line does not take messages away.** When a Kimi Code or Antigravity CLI history had a damaged line and had grown, the shorter reading could replace the complete one. Now the last complete reading stays until the file can be read again. For every agent whose history is read line by line, the Field Guide names such a file, for example "Not updated, damaged line in wire.jsonl".
- **The Launchpad starts what you picked.** On a slow start, the folder or the agent you had just picked could be replaced by the default, so an agent could start in the wrong folder. When the app cannot listen to a terminal, it now shows the error and starts nothing, instead of an empty terminal.
- **Enter does not give consent by accident.** On the first start, pressing Enter to look at the list of folders could give consent to read them. Now only the button does.
- **The live view shows what is there now.** An agent that had ended could come back, its panel could stay open, and the number of turns stood still. A waiting Claude Code subagent opened the session of its parent. With one project inside another, the "needs you" of the inner one could be missing. The waiting time of a session that came back also counted the time in between.
- **Pictures and PDFs in tool results of four agents stay out of the archive.** Claude Code puts them into its history as long text, for example a screenshot, and Factory Droid, iFlow and Qoder use the same format. Armillary now keeps only their type, as it already did for the ones in messages. What an older version stored goes away at the first import after the update. It stays when the agent's file is gone, no longer has that message, or cannot be imported. Thanks to @AKSHAYKUMAR1505 (#61).
- **Find in a session marks the right place.** Behind letters such as the Turkish capital İ, the marks were shifted. Thanks to @gavloz-dev (#78). A match could also be marked in the wrong tool, and open a change that had nothing to do with it.
- **The Folio says when a session is cut off.** It shows the first 20,000 messages. It now says so when a session is longer, and when a search result is in the part that is not shown. A session with tool calls but no messages shows its tool calls.
- **The Folio fits a small window, and scroll bars follow the theme.** In a window of about 1024 by 768 the title of a session broke into one word per line and pushed the session out of sight. In the dark theme, scroll bars were white when macOS always shows them.
- **Lists do not show older results.** Search kept the old results ready to click while a new search was running. A list of sessions could skip the newest one, or show one twice, when an import ran at the same time.
- **New agents are noticed.** While Armillary is open, it looks once a minute for newly installed agents and imports their history.
- **Deleting the archive tells you when something may be left.** It reported success when the folder with temporary copies could not be read. Escape closes the question also after a click on its text, and the keyboard shortcuts of the page do not work behind it.
- **The Switchboard sees one more difference.** One argument with a space and two separate arguments of an MCP server looked the same.

## What changed in 0.1.4

- **T3 Code threads are imported when Armillary does not already read the agent.** T3 Code runs other agents in threads and keeps all of them in one SQLite database, `~/.t3/userdata/statev2.sqlite`. Most of those agents also write history files of their own, which Armillary imports from there. So a T3 Code thread is imported only when every agent it used is known and none of them is one that Armillary reads: for example Devin, Auggie, Junie, Grok Build, Kiro, Mistral Vibe or Poolside. Threads of Claude Code, Codex, Cursor, OpenCode, Copilot, Antigravity, Factory Droid, Kimi Code, Qwen Code and the others that Armillary imports are left out, also when they ran through the ACP registry. So are threads whose agent is not known: your own ACP commands, an agent that is no longer in T3 Code's settings, and threads brought over from T3 Code's first version or from another computer. Threads come in at the first import after the update and are filed under the agent when it is in the catalogue (Devin, not T3 Code). Reasoning, notices, approvals, attached files, token counts and deleted threads are not imported. If you switched an existing T3 Code provider to another agent, its older threads can be taken for the new agent, and then they can be in the archive twice; Armillary notices it only when the provider's id names the earlier agent. When T3 Code clears old tool steps to save space, or its database comes back from a backup, the archive keeps what it has. The database can be larger than 64 MiB when it is on the same APFS disk as the temporary folder, as it normally is; the limits then count for each thread. Which agent a registry thread used is only in T3 Code's `settings.json`: see PRIVACY.md for what is read there. Tested with invented data made after T3 Code's public source, not with a real T3 Code history.
- **A task that went on during an update gets its newer messages.** A new version of Armillary can count the same file differently. When its count was smaller, it took a Cline, Roo Code or Kilo Code task for a cut-off one and refused its newer messages at every import. This could happen to a task that went on between the last import by 0.1.2 and the first one by 0.1.3. Armillary now compares the messages. Tasks that were stuck get their messages at the next import.
- **Leftover copies go away.** To read an agent's database, Armillary makes a private copy in the Mac's temporary folder and deletes it right after. When the app was killed in that moment, the copy stayed. The next start now removes such copies when they are an hour old.

## What changed in 0.1.3

- **A replaced history file with the same messages is imported again.** When a history file was replaced by a new file, by a backup or by an agent that saves a new file and renames it, sessions of Aider, Antigravity CLI, Factory Droid, Gemini CLI, GitHub Copilot CLI, Kimi Code CLI, Open Interpreter and Qwen Code stopped being imported for good, also when nothing in them had changed.
- **Forked Codex sessions are imported.** Codex copies the history of the first session into the file of a fork, with the header of the first session. Such a file was refused as "multiple native sessions". It is imported now, under the fork's own id.
- **Codex and GitHub Copilot CLI sessions have their messages.** The importers looked for the messages in a place where these two agents do not write them, so a session came in empty. Codex sessions now also have their tool calls, the results and the model; Copilot CLI sessions have the results of tool calls. Sessions that were already imported are filled in at the next import. Copilot CLI normally does not save the tokens of a reply in its session file, and then a session has no token count.
- **A message that is in a history twice is imported once.** Gemini CLI saves a reply again each time it changes, for example when a tool finishes. Each version came in as its own message, with its own tokens. Now the last version counts, in its first place, and a Gemini CLI session also has its model. A Gemini CLI session with an attached file, and a Claude Code, iFlow or Qoder session with a line that was written twice, are no longer refused.
- **iFlow and Qoder tokens are counted once.** A reply that is written as several lines counted once per line, as it did in Claude Code before 0.1.2.
- **One history that cannot be stored does not stop the others.** When the archive refused one session, the import of that agent ended there, and all its later sessions were missing without a word. They are imported now, and the refused one is listed.
- **A moved or copied history keeps working.** After a history folder was copied, the import of Amp, Claude Code, Codex, iFlow and Qoder stopped at every run. After a move, the new messages of a session were refused for good in the agents whose messages have no id. The session is now kept from the file that has the most of it. Tokens that only the other file counted stay in its total.
- **A half-written file takes nothing away.** When an agent was read while it wrote, a Kimi Code session could lose its messages until the file was whole again, and a Roo Code or Kilo Code task got the messages of another file and was refused from then on. Sessions now stay as they were.
- **Antigravity CLI sessions grow.** New messages of a conversation were not imported as long as Antigravity's list of prompts stayed the same, and its title and start came from the last prompt instead of the first. Each conversation is now read on its own.
- **Kimi Code tool calls keep their order,** and a session with several of them in a row is no longer refused at the second import.
- **A clock that was set back does not refuse a session.** An end before the start is left out instead. A running token total, as in Codex, is the last one in the file, also when the clock says otherwise.
- **A history from a backup keeps its last token count.** Codex writes the tokens after the messages. When the file was replaced by a backup that ended between the two, the total went down.
- **Two copies of Armillary can run at once.** When both imported, one could stop with "database is locked", and two first starts at the same moment could fail with "table agents already exists". They wait for each other now.
- **OpenCode 2 and complete OpenCode tools.** OpenCode 2 keeps its sessions in new tables, and Armillary went on reading the old ones, which no longer change. A session from before the update keeps the messages it had, also the summaries and tool results that OpenCode 2 does not copy, and new summaries are imported too. Tool calls of both versions came in as "unknown" without input or result; they have all three now.
- **Goose sessions have times and tools.** Goose stores its times without a time zone, so a session had no start and its messages no time. Tool calls and their results were empty messages.
- **Qwen Code sessions have their messages.** Qwen Code writes messages in the format of the Gemini API, which was not read, so its sessions came in empty.
- **Aider sessions start at the right time.** Aider writes the local time of the computer. It was read as UTC, so a session was some hours off and could be on the wrong day.
- **A Claude Code subagent does not take the place of its session.** Claude Code 2.0 kept the transcript of a subagent beside the one of its session and under the same id. The one that sorted first was imported and the other refused, which could be the real session. A subagent is a session of its own now, below the one that started it. Sessions that were taken for each other are put right at the next import. The wrong entry goes away only when the right one has every message of it, otherwise both stay.
- **A damaged database is reported.** The history database of Crush, Cursor CLI, Goose, Hermes Agent CLI or OpenCode could be damaged, and the import said nothing.
- **Roo Code, Kilo Code and older Cline tasks have the answers of their tools.** Only the calls were imported, so you saw that a file was read or a command was run, and never what came back. A message that held nothing but such an answer was missing. Tasks that were already imported get them at the next import. Thanks to @gavloz-dev (#50).
- **A Claude Code session with a PDF is imported.** The archive keeps a mark where the document was, not the document itself. Thanks to @atirupati7 (#44).
- **An honest duration in the Folio.** A session that has no end says "still open" only when the agent says that it still works or waits, otherwise "duration unknown". A short one says "less than 1 min", and a round hour has no "0 min" behind it. Thanks to @KaranDev316 (#30), @TariQMah (#39) and @Adihtya (#46).
- **Headings keep long words.** A web address or another very long word at the start of a prompt vanished from the heading. It is cut now, and the full text is below. Thanks to @Poda204 (#41).
- **Sessions that stay refused after 0.1.8.** Two rare cases of Kimi Code are refused with a notice, and nothing stored is lost: a history taken over from the earlier Kimi CLI that 0.1.8 had imported, and the first session of a fork that 0.1.8 stored in its place, when the fork's file is gone or has lost words since. A Qwen Code chat is refused when you move its file to another project folder and then go back further in it than before.
- **Messages that can show twice.** In rare cases, such as loading a saved checkpoint, Gemini CLI writes turns again without a summary, and they show twice. When 0.1.8 stored an Open Interpreter thread and the one it started as one session, and the file has lost some of those messages since, the messages that are in both show in both sessions.
- **Codex forks without their first chat.** While the first chat is cut or gone, a fork that takes back or changes its own messages is not updated, and its token count grows only with a new message.
- **Hermes.** Messages sent to steer a running agent and rows that are only for the model are not handled. A long chat that Hermes splits into linked sessions shows as several sessions.
- **"Needs you" labels do not overlap in the Orrery.** Their room was measured without the waiting time. Thanks to @atirupati7 (#35).
- **The archive has a new version.** An archive from 0.1.2 or earlier opens with its content unchanged. An older version of the app cannot open an archive that 0.1.3 or later has opened. It says so and offers to move the archive aside.

## What changed in 0.1.2

- **Claude Code tokens are counted once.** Claude Code writes one reply as several lines and repeats the reply's token count on each of them. 0.1.1 added up every line, so totals were too high. A reply now counts once. Totals already in your archive are corrected on the next import, for transcripts that are still on disk.
- **Sessions that were cut off are imported.** When an agent is stopped while it writes, the last line of its transcript can end in the middle. 0.1.1 skipped such a session completely. The lines before the cut are imported now.
- **Replaced transcripts keep their tokens.** When an agent replaces a transcript with a new file, replies that are only in the old file stay in the total, also while the new file grows. This works only while no line of the new file holds a different message than the archive has for that line (see Known limits). Importing the same replaced file a second time no longer fails.
- **Search follows the page.** The arrow keys move through search results in the order you see them. Thanks to @KaranDev316 (#26).
- **The calendar stays reachable.** One day can always be reached with Tab, also after you change the month. Thanks to @KaranDev316 (#27).
- **A failed search says so.** It clears the old results and shows a message. Thanks to @KaranDev316 (#28).
- **The archive has one new table.** An archive from 0.1.1 or earlier opens with its content unchanged. An older version of the app cannot open an archive that 0.1.2 has opened. It says so and offers to move the archive aside.

## What is in 0.1.11

- **The first run, "the observatory opens".** A WebGL2 title sequence: night falls, an armillary sphere assembles ring by ring, a consent plaque lists what Armillary reads and never does, each agent it finds ignites as a star while its history imports, constellations form around your projects, and the view hands over to the Orrery. Driven by the real detection and import. Skip with Escape. Replay any time from the rail. Nothing is scanned until you consent.
- **Seven views:** Orrery (live sessions as planets around project suns, with a "needs you" state), Almanac (history by day), Folio (a session read as a parchment document), Field Guide (81 built-in agents, with where each keeps its data and how much Armillary can do), Switchboard (MCP servers and rules files side by side, read-only), Launchpad (start a command-line agent or a shell in an embedded terminal in a project), Search (one full-text search over every imported session).
- **History import for 23 agents:** Aider, Amp, Antigravity CLI, Claude Code, Cline, Continue, Crush, Cursor CLI, Factory Droid, Gemini CLI, GitHub Copilot CLI, Goose, Hermes Agent CLI, iFlow CLI, Kilo Code, Kimi Code CLI, Open Interpreter, OpenAI Codex CLI, OpenCode, Qoder CLI, Qwen Code, Roo Code, T3 Code. The other 58 catalogue entries are detected, not imported.
- **One private archive** (SQLite with full-text search) in the app's data folder, owner-only permissions, imports that do not overwrite newer complete history with an incomplete read, and a shared data contract (`crates/model/CONTRACT.md`, namespace `armillary.cf.v1`) between importers, archive and interface.
- **Two themes:** night, and the light "Day almanac".
- **Privacy by construction:** consent before any read, checked in the core for every command that reads agent folders, with a clear "not given access" state after Not now; credential files never opened, also through links; links that leave an agent's folder or project not followed; read-only access to agent files; a content security policy that allows connections only to the app itself; no network calls, telemetry or update check in the app. Details and caveats: PRIVACY.md.
- **Delete archive and reset** in the rail stops the watcher, the live detector and any import (a running live-detector pass and an import that is about to start stop immediately; a file already being read finishes and nothing new is read), then removes the archive (with any copies kept by "Move it aside"), the first-run choice and the app's local storage after a confirmation. A damaged archive, or one from a newer version, is explained with a way to move it aside instead of stopping the launch.
- **Safer launching:** the Launchpad only starts agents from an allow-list or a plain shell, with a resolved executable path, and ends every terminal when the app quits. Generic program names (for example `zero`, `happy`, `jan`) are not reported as installed agents without corroborating evidence.

## Known limits

- **A process with several running transcripts gives one live line.** When one agent process has a main chat and the sidechain files of its subagents at once, the Orrery lists one of them rather than each.
- **A chat that went on differently after its shared database shrank or was replaced.** Crush, Hermes, Goose, OpenCode and Kilo Code keep many chats in one database file. Current versions of Crush make their database file smaller when you delete a session. Hermes can do that when it clears old sessions. After a restored backup or a move to another Mac, the file is a new one. 0.1.11 now decides each chat on its own. Chats whose stored messages still fit come in, and so do new chats, also when an older version had refused the whole database. A chat that went on differently after its database shrank or was replaced stays as it is stored. Its new messages do not come in, and the Field Guide names it at every import. A larger database copied into the same file is not recognized as another one, and a turn that was taken back and is shown again can be stored twice. "Delete archive and reset" reads everything again, but sessions whose files are gone are then lost. A Gemini CLI chat of the versions 0.44 to 0.63 and a Codex fork in the newer format can be refused in the same way, when their files were replaced and 0.1.8 had read the new ones.
- **The new rewrite protection needs another live copy of the session.** If the only copy is rewritten, or the other copy has been deleted, Armillary can accept the rewrite by the archive's existing rules.
- **Not externally audited.** Internal safety reviews found consent, link, export and deletion problems that this version fixes; no independent third-party audit has been done.
- **Export redaction is not a guarantee.** The Folio exports Markdown or HTML through the macOS save panel. Redact is on unless you turn it off and masks the shapes it recognises; a secret in a shape it does not recognise is still exported.
- **64 MiB and 250,000 records per file.** Each history file, and each SQLite database or write-ahead log, is read whole and skipped above 64 MiB or 250,000 records, for every imported agent except T3 Code, where the limits count for each thread. A compressed chat of Codex or Open Interpreter counts with its unpacked size, and a fork in the newer format together with the part it shares. The Field Guide shows "Skipped, too large" with the limit and the file's name. Very long sessions in one file are not imported. For Roo Code, Kilo Code tasks and Cline, whose conversation spans several files, a task whose conversation file is too large can appear with fewer messages.
- **20,000 messages in the Folio.** Of a longer session, the Folio shows the first 20,000 messages and says so. Search covers all of them.
- **Very common words are not ranked.** When a search has more than 200,000 matches, the newest sessions come first. All results of the first page can then come from one long session. The matches are counted before the filters, so the order stays like this when a filter leaves only a few.
- **Memory and disk space.** After a search in a big archive, Armillary can keep up to 64 MB more memory until the next import has ended. While an import runs, the log file next to the archive can get big. In tests it reached 153 MB during a first import and 109 MB during the first import after the update, and was a few MB afterwards.
- **Not now, a later decline and Delete archive and reset.** Choosing "Not now", declining on a Replay, or choosing Delete archive and reset stops the watcher, the live detector and any import: a running live-detector pass and an import that is about to start stop immediately; a file already being read finishes and nothing new is read. After "Not now" or a later decline, sessions imported earlier stay in the archive (and in the Almanac, Folio and Search) until Delete archive and reset.
- **The archive keeps deleted transcripts.** When an agent deletes its own transcript file, the archive keeps its copy until you remove that session from the archive or use Delete archive and reset.
- **Claude Code token totals.** Totals for sessions whose transcript is no longer on disk stay as an earlier version counted them, which can be too high. Output totals can be a little low, because Claude Code describes that number in its transcripts as a placeholder.
- **Rewritten transcripts.** If an agent replaces a history file by a new one, and a line of it holds a different message than before, Armillary keeps what it had for that session and does not import the new file. The Field Guide names it.
- **Copies that went different ways.** For Cline, Roo Code, Kilo Code and Continue, the file in the agent's usual folder is normally the session, and a differing backup is the saved copy. In rare cases a backup keeps the place of the session, for example when it differed first, later agreed with the usual file and grew longer, and the usual file then went another way. The usual file is then the one called "Saved copy of". No messages are lost. For the other agents, including Codex, Armillary keeps the file it imported first, which can be a backup, and the Field Guide names the other one.
- **Saved copies stay.** A saved copy stays when its file later agrees with the session again. The one exception is the old task of a Cline session that continues it: it is joined when the session has everything the task had. Tasks in a separate VS Code folder, backups, and tasks from whose middle Cline cut words stay separate. Two equal backups that differ from the session give two saved copies. Messages that both files have are found in both.
- **A conversation taken back to an earlier message.** This is about Cline, Roo Code, Kilo Code and Continue. The file gets shorter, and if Armillary reads it then, it keeps the longer version it has and leaves out new messages for now. The Field Guide names the file, for some files only when new messages follow. Most files come in again when they are as long as before, and then the new messages replace the old ones. A Cline session whose messages have ids comes in only when it agrees again. Old messages that another file still has are kept in a saved copy. A Codex rewind instead stays one entry when its rollouts say where the conversation continues, with the undone part in Taken back.
- **Messages an agent edits or leaves out in its own file.** In Goose, Crush and Hermes, the old wording is kept in a Taken back session when this version can tie it to the chat; if another file already owns that Taken back session, the one chat behaves as before. Codex turns undone in a rewind are kept the same way when the rollout files say so. Elsewhere, outside the protected rewrite case of 0.1.10, if an agent rewrites a history file and edits a message or leaves one out, the old words can go from the archive too, without a notice. For Cline, Roo Code, Kilo Code and Continue they are kept in a saved copy when another file of the session still has them. For the other agents they come back only when the rewritten file is just the beginning of the old conversation, with nothing new after it, and another file still has the rest. A recovered message goes again when the first file writes a new one in its place.
- **Token totals of a file that got shorter.** If the file of a session of Claude Code, Factory Droid, iFlow or Qoder was replaced by a shorter one or cut short before 0.1.5 or later first reads it, the tokens that were only in the earlier file no longer count in the total of the session. Its messages stay.
- **Going back to 0.1.10.** The archive opens, but 0.1.10 does not know removed chats and can read one in again. The next start of 0.1.11 removes it again. It also does not show pins, and its older search can miss Chinese or Japanese text in rows already reindexed for character search.
- **Going back to 0.1.9.** 0.1.9 can open the archive, but it does not know the rewrite protection added in 0.1.10. After 0.1.10 has refused a conflicting rewrite, 0.1.9 can accept the rewritten copy when it reads the file again. It also does not show pins, does not know removed chats, and its older search can miss Chinese or Japanese text in rows already reindexed for character search.
- **Going back to 0.1.8.** 0.1.8 can open the archive, but reads the files in the old way again. In a test it took the answers of tools in Continue and Open Interpreter, the shell commands and subagent reports of Crush and some messages of threads in the newer format out of the archive, put turns that were taken back into the conversation again, and refused a Codex fork, an old Gemini CLI chat, a Kimi Code fork and an Open Interpreter fork. After new messages in those files, 0.1.8 also lost a message of the old Gemini CLI chat. When 0.1.9 ran again, everything was back and in its place, because the agents' files were still there. What 0.1.8 takes out of a session whose file is then deleted is lost.
- **Going back to 0.1.7, 0.1.6, 0.1.5 or 0.1.4.** They were not tested with an archive of 0.1.11. They read the agents' files in the old way, as 0.1.8 does, so expect at least the same.
- **Tasks taken back during the update.** This is about a Roo Code, Kilo Code or Cline task that you took back to an earlier point after 0.1.2 or older last read it, and before a newer version first does. The messages after that point can be missing from the archive, or the archive keeps the old messages and leaves out the newer ones. To avoid it, let the old version run once more right before you update.
- **Verified on sample data.** The built app was run end to end on a synthetic home folder (an invented developer and five invented projects). It has had little exercise against real agent folders.
- **Importer fidelity.** The importers were tested against synthetic files shaped like each agent's real layout, not against every real release. Known gaps: Codex failures and plan updates are not mapped; Cursor CLI and Amp import tool calls but not their results; Aider and Amp sessions have no project; Cursor CLI times are the chat's creation time; Kimi Code's thinking and the logs of its subagents are not imported, only the answer of a subagent; chats that very old versions of Gemini CLI saved as one JSON file are not read. Full list: `demo/dataset/README.md`.
- **"Needs you"** appears only from an agent's own waiting signal; otherwise a session shows as working, idle or unknown. After `/clear`, the old chat stays listed as idle until the new one has its first message. A resume list without a choice says nothing, so the resumed chat appears with its first new message. With one project inside another, a waiting session can still be hidden when another session of the outer project was written since the last look, or when Armillary starts before a resumed session has written anything.
- **Windows and Linux are not supported in 0.1.** Windows history reads fail closed by design.
- **Switchboard is read-only.** Copying a server or rule between agents (with a diff preview and backup) is planned for 0.2. Chorus and Relay are not built.
- **The archive is not encrypted** and holds a copy of the imported transcripts. A secret that was typed into a transcript is copied with it.
- **Sample-data mark.** When the interface runs on the built-in presentation snapshot (the browser build with `?presentation=1`, as in the screenshots), the rail shows a small "Sample data" mark.
- The code is MIT licensed (see LICENSE).

## Tests

Run `tools/test-all.sh` to run every suite (the Rust workspace, the Tauri app crate and vitest in app, design, ui/orrery, ui/folio and ui/firstrun) and print one total.
