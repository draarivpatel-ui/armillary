# Import an export file

For personal accounts on the web, request a download in [ChatGPT](https://help.openai.com/en/articles/7260999-exporting-your-chatgpt-history-and-data) under Settings > Data controls > Export data, or in [Claude](https://support.claude.com/en/articles/9450526-export-your-claude-data) under Settings > Privacy > Export data.

In the Field Guide, choose **Import an export file**. If Claude sends a manifest, download `conversations-000.zip` from its list and pick that ZIP, not the manifest. If the list has more than one conversations ZIP, pick each one, one at a time. Armillary never follows download links.

Choose one ZIP or one JSON file at a time. A ZIP can hold `conversations.json` or numbered parts such as `conversations-000.json`. If one ZIP contains another, take out the conversations ZIP first.

## What stays in the archive

Armillary keeps questions and answers from one branch. For ChatGPT it follows the selected reply. Claude downloads usually do not mark a selection. After an edit or retry, Armillary follows the branch with the newest last message, which may not be the one you saw. File order breaks ties or fills in for missing times. Older lists without links stay in file order. The result counts other answers, not the questions on those branches.

Each service has its own chat IDs. Shorter copies never cut a chat short. Removed chats stay removed. Keep your download. A longer chat grows only if the saved messages still match.

If a saved part would be lost or replaced, Armillary keeps the first copy and **leaves out later messages on that branch**. Updating Armillary or removing the chat will not repair it. Only starting with an empty archive lets you import it afresh. Delete archive and reset also throws away every other saved chat, including ones whose original files are gone.

## What is left out

- This is a text archive. Voice transcripts and unnamed Claude pastes are text. Named files keep their names, not their contents. A photo may say "Image" and an unnamed Claude upload says "File". Recordings, video, pictures and generated files are not copied.
- ChatGPT Canvas documents and Claude artifacts, previews and widgets are not rebuilt. Armillary skips tool calls, their output, thinking and hidden instructions where the file shows what they are. Without those labels a progress note or tool request can look like an answer. Code in ordinary message text stays.
- Interactive ChatGPT replies use the readable text when supplied. Citation markers are removed from answers. Other markers can remain. Citations, search cards, charts and controls are not recreated. Projects, settings, memories, ratings and shared links from other files are not imported.
- Empty chats and chats with no visible messages are ignored. A broken chain or missing ChatGPT selection cannot be read reliably. Very large or complex chats, including those over 8 MiB, are skipped and counted separately.

The limit is 1 GiB of conversation JSON and 100,000 chats per choice. A ZIP can hold 250,000 entries, including up to 10,000 conversation files. If the ZIP has too many entries, unzip it and pick the conversation JSON files one at a time. Cancel, closing the app or a file error can leave finished chats saved. Choose the file again to continue.
