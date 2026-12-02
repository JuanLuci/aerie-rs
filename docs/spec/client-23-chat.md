# Client 23 · Chat box

How the official client shows chat messages and handles the chat input. These
notes come from studying the official client and contain no code. Message text
and styles are covered by client-19.

## Message log

Each incoming message is turned into two labels, built from the same styled
spans:

- **The full log**, which is visible while chat is open. When it has more lines
  than the `MaxChatMessages` user setting, the oldest lines are removed.
- **The recent overlay**, which is visible while chat is closed. Each message
  here is given an expiry time 5 seconds after it arrives. Every frame, expired
  messages are removed from the front of the overlay, and their label in the
  full log is kept.

When the overlay becomes empty while chat is closed, the overlay is hidden.

Links in a message call the link handler when clicked. Hovering over a tag in a
message shows its hover text.

## Sent history

- The client remembers the last **20** messages and commands sent. When full,
  the oldest one drops out.
- A message is not pushed if it is identical to the newest one already in the
  history.
- The history is saved to `CommandHistory.json` in the user data folder after
  each send, and loaded again on start.
- Sending also clears the input field.

With no suggestion list showing:

- **Up** steps back in the history.
- **Down** steps forward.
- Going past the newest entry gives an empty input.
- The input field takes the entry's text, with the cursor at the end.

## Command suggestions

While a suggestion list is showing:

| Key | Action |
|---|---|
| Up, Down | Move the selection, clamped to the list. |
| Tab | Select the next suggestion. |
| Shift+Tab | Select the previous suggestion. |
| Enter, Ctrl+Space | Accept the selected suggestion. |
| Esc | Close the list. |

After a Tab, focus stays in the input field.

## Not covered here

- The default value of `MaxChatMessages`.
- The look of the chat box.
- How suggestions are built from the command tree.
