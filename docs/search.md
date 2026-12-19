# Searching your fonts

The search box at the top of the library finds fonts as you type. Type a few letters of a font's
name and the list shows only the fonts that match. This guide shows how to search more precisely:
leave fonts out, pick among several names, and filter by folder, style, format and more.

The search always looks inside what is open on the left: All Fonts, a folder, a collection, a tag
or a smart filter. To search the whole library, open **All Fonts** first.

Capital letters and accents don't matter: `cafe` finds "Café", and `ARIAL` finds "Arial".

## The basics, by example

| You type | You get |
|---|---|
| `arial` | Every font with "arial" in its name, style, designer, foundry or one of its tags |
| `sans bold` | Fonts that match **both** words |
| `-arial` | Every font **except** those that match "arial" |
| `sans -arial -lato` | Fonts that match "sans", but not Arial and not Lato |
| `+arial +lato` | Fonts that match **either** word: all Arial and all Lato fonts |
| `in:260526 +arial +lato` | The Arial and Lato fonts in the folder "260526" |
| `in:260526 -arial` | Everything in the folder "260526" except Arial |
| `"open sans"` | The words together, space included, in that order |
| `=arial` | Only the family called exactly "Arial", not "Arial Narrow" |
| `is:variable -is:active` | Variable fonts that aren't active |

## The three kinds of words

- **Plain words** have to match. `sans bold` keeps fonts that match "sans" **and** "bold".
- **Words with `-` in front** must not match. `-bold` leaves out every font that matches "bold".
- **Words with `+` in front** are a choice: a font has to match at least one of them. `+arial
  +lato` keeps Arial fonts and Lato fonts.

You can mix all three: `sans +arial +lato -narrow` keeps the fonts that match "sans" **and**
either "arial" or "lato", **but not** "narrow".

The `-` and `+` only count at the **start of a word**, after a space. Inside a word they are part of
it, so `bebas-neue` searches for "bebas-neue" and doesn't leave anything out.

## Filters

A filter is a word of the form `name:value`, with no space after the colon. Every filter can have
`-` or `+` in front: `-is:active` means "not active". If the value has spaces, put it in quotes:
`style:"bold italic"`.

### Where a font is

| Filter | Finds the fonts | Example |
|---|---|---|
| `in:` | in a folder, collection or tag whose name contains the value | `in:poster` |
| `folder:` | in a folder whose name contains the value: a library folder or any folder inside it | `folder:260526` |
| `collection:` | in a collection whose name contains the value | `collection:wedding` |
| `tag:` | with a tag whose name contains the value | `tag:retro` |

### What a font is called

| Filter | Searches | Example |
|---|---|---|
| `name:` | only the family name | `name:grotesk` |
| `=` | the whole family name, exactly | `=arial`, `="open sans"` |
| `style:` | only the style names | `style:condensed` |
| `by:` (or `designer:`) | only the designer | `by:frutiger` |
| `foundry:` | only the foundry | `foundry:adobe` |

### What a font is like

| Filter | Finds |
|---|---|
| `is:variable` | variable fonts |
| `is:italic` | families with an italic style |
| `is:mono` | monospaced fonts |
| `is:favourite` | your favourites (`is:favorite` works too) |
| `is:active` | active fonts |
| `is:inactive` | fonts that aren't active |
| `is:partly-active` | families with some styles active |
| `is:system` | fonts installed in the system |
| `is:store` | fonts downloaded from Google Fonts or Noto |
| `is:problem` | fonts that need attention, as in **Needs Attention** |
| `is:waiting`, `is:conflict`, `is:damaged`, `is:installed` | fonts in that activation state |
| `category:` | `sans`, `serif`, `slab`, `mono`, `script`, `display`, `symbols`, `maths`, `emoji`, `other` |
| `script:` | fonts that cover a writing system, by its English name or code: `script:arabic`, `script:cyrillic`, `script:Grek` |
| `format:` | fonts in a file format: `ttf`, `otf`, `ttc`, `otc`, `woff`, `woff2`, `suitcase` |
| `has:` | fonts that contain **every** one of these characters: `has:€£` or `has:ßẞ` |

### Numbers and dates

| Filter | Finds | Examples |
|---|---|---|
| `styles:` | families by number of styles | `styles:1`, `styles:>6`, `styles:>=4`, `styles:<3` |
| `added:` | fonts added recently | `added:7d` (7 days), `added:2w` (2 weeks), `added:3m` (3 × 30 days), `added:1y` |
| `added:` | fonts added on a day, in a month or a year | `added:2026-12-05`, `added:2026-12`, `added:2026` |
| `added:` | fonts added after or before a day | `added:>2026-11-30`, `added:<2026-01-01` |

## When something isn't right

- **A filter name the app doesn't know** (a typo like `iz:active`) is searched as plain text. A
  warning note above the list says so.
- **A value a filter doesn't know** (like `is:sparkly` or `format:svg`) finds nothing, and the note
  says that too.
- **Nothing found?** Check the spelling, remove a word, or open **All Fonts**: the search only looks
  inside what is open on the left.

Filter names are in English in every language of the app, so a search works the same everywhere.

## Saving a search

The **Sort and Filter** button next to the search box has **Save Search as Smart Filter…**, which keeps a search as a smart filter. Plain
words, `-` words and most filters become its rules. The button is off when a smart filter can't hold
the search:
- `+` words next to other words;
- `style:`, `in:`, `folder:`, `collection:`, `tag:` and `has:`;
- `is:` filters other than `is:variable`.

## Quick reference

```text
word            must match            -word           must not match
+word +word     one of them must      "two words"     a phrase
=Name           exact family name     name:value      a filter

in:  folder:  collection:  tag:       name:  style:  by:  foundry:
is:variable italic mono favourite active inactive partly-active system store problem
category:  script:  format:  has:  styles:  added:
```
