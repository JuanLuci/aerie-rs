# Client 19 · Text markup in messages and labels

How the official client renders the small markup found in translated
strings and server messages, such as `<color is="#be1717">10%</color>`.
A client that shows these tags as plain text displays them raw (issue
#191). Written from studying the official client and its language
files; no code.

## Where it applies

Translated strings (`.lang` files, client and server) and the text of
formatted messages are parsed for markup before they are drawn: chat,
HUD texts, tooltips, death screen, pages.

## Syntax

The text is read left to right with a stack of styles. The current
style (from the stack) applies to every character outside tags.

| markup | effect |
|---|---|
| `<b>` … `</b>` | bold |
| `<i>` … `</i>` | italic |
| `<u>` … `</u>` | underline |
| `<s>` … `</s>` | strikethrough |
| `<color is="#rrggbb">` … `</color>` | text colour |
| `<a href="url">` … `</a>` | link (clickable where links are allowed) |
| `<msg key="translation.key"/>` | inserts the translated string for that key, itself parsed for markup |
| `<item is="ItemId" displayName="..."/>` | an item reference: shown as the item's name in brackets (the `displayName` when given), styled as an item tag |

Rules:

- Tags nest; a closing tag ends the innermost open tag of its kind.
- A backslash makes the next character literal, so `\<b>` shows `<b>`.
- Anything that is not one of the tags above (for example a
  placeholder like `<player>` in a command's usage text) is left as
  text.
- At the end of the text, whatever is left is drawn with the current
  style.

## What our client needs

- Parse these tags in every displayed translated or server string.
  Draw the runs with their style (colour, bold and so on) instead of
  printing the markup.
- Keep unknown tags as text, and honour the backslash escape.
