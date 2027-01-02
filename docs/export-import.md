# Import an export file

For personal accounts on the web, request a download in [ChatGPT](https://help.openai.com/en/articles/7260999-exporting-your-chatgpt-history-and-data) under Settings > Data controls > Export data, or in [Claude](https://support.claude.com/en/articles/9450526-export-your-claude-data) under Settings > Privacy > Export data.

In the Field Guide, pick a ZIP or one JSON file. A ZIP may hold `conversations.json` or numbered parts such as `conversations-000.json`. If a ZIP contains another ZIP, choose the inner file yourself.

Armillary reads visible questions and answers from the current ChatGPT branch and from Claude message lists. It follows Claude's current branch when one is named. It counts other visible answers without saving them. It skips damaged conversations, ambiguous branches and ChatGPT chats with no current message. It leaves out system messages, thinking, tool records and file contents.

Each service has its own chat IDs. Equal titles or matching words do not join chats across sources. A longer conversation extends the saved one only when the messages already there still match. A shorter or edited copy does not replace it. Removing a chat keeps it out of later imports from the same service.

Cancel, closing the app or a file error can leave finished chats in the archive. Choose the export again to continue. A broken list or ZIP can stop the whole read.

The reader accepts up to 1 GiB of conversation JSON and 100,000 entries in the conversation lists. A ZIP can have at most 10,000 entries and be at most 2 GiB before and after expansion. Its directory headers must start within 8 MiB of the first one. A conversation over 8 MiB, 120 levels deep or 200,000 structural markers is skipped. These formats were tested with invented data, not personal exports.
