# sakofa brand guide

<img src="assets/logo.svg" width="260" alt="sakofa logo">

## Name

Write it **sakofa**, always lowercase, including at the start of a sentence and in titles.
Never write "SAKOFA" or "Sakofa". Say it *sah-KOH-fah*.

The name blends two roots:

- **Sanskrit *sakṛt*: "once".** Each crate is compiled once.
- **Akan *Sankofa*: "go back and fetch it",** the Adinkra symbol of a bird reaching back for
  an egg: return for what was already made instead of making it again.

Together: *build it once, then go back and fetch it.* When explaining the name, credit both
sources plainly. Don't use the Sankofa bird or other Adinkra symbols as a logo or decoration:
they belong to Akan culture, and the mark below already tells the same story in our own terms.

## Story first, features second

People forget feature lists; they remember a scene they recognize. Every surface (README, site,
launch posts, social card, `sakofa --about`) opens with the same three beats, in this order:

1. **The scene** (the pain, true and specific):
   > Five agents, five worktrees, one project. Each one spends ten seconds to several minutes
   > recompiling code this machine already compiled, one folder over.
2. **The turn** (the name is the fix):
   > In Akan, *Sankofa* means "go back and fetch it." sakofa does that for Rust.
3. **The proof** (one number, right away):
   > Five agents on bottom: 8.5 minutes with cargo, 4.3 seconds with sakofa. Unsure? It just
   > runs cargo.

Features, design, limits and configuration come after, never before. Rules:

- Only true stories. Describe what happens; never invent an anecdote, a user or a quote.
- The story stays under about 60 words; then show numbers.
- Mention Sankofa once per surface, crediting its Akan origin. No puns on it, no bird mascot.
- Keep the honest limits on every long surface: they are part of the story (reuse you can
  trust), not fine print.

## Tagline

> **Every new worktree starts already built.**

It names the outcome people feel (an agent, a branch or a clone that is ready instantly), not the
mechanism. Use it as the headline everywhere; the Akan meaning goes in the first paragraph.

How it works, in one line (subhead, or where the outcome is already clear):
*Compile each crate once. Reuse it everywhere.* "Once" echoes the Sanskrit half of the name
(*sakṛt*).

Audience: people running several coding agents, branches or worktrees on one Rust repo. Say
"agents" and "worktrees", the concrete things; avoid buzzwords such as "software factory".

Second line (the trust promise): *Restored only when every input matches, verified by content
hash. Unsure? It just runs cargo.*

Short form for badges and bios: *Built once. Fetched after. Never rebuilt.*

Retired: "Never compile the same code twice." (a feature, not a picture); "Compile each crate
once. Reuse it everywhere." as the headline (now the how-it-works line).

The brand is **reuse you can trust**, not raw speed. sakofa does not make a single compile
faster; it makes repeat compiles disappear (new worktrees, branch switches, CI, other projects).
Copy that implies faster edit loops is off-brand until it is true and measured.

## The mark

Two crates: a solid one in front of a dashed echo.

- **The solid crate** is this build.
- **The check on its face** is verification: it was restored only because every input hashed
  identically.
- **The dashed echo behind it** is the earlier build it came from: the work you don't repeat,
  and the thing you go back to fetch.

| File | Use |
|---|---|
| `assets/logo.svg` | Primary lockup (mark + wordmark) on light backgrounds |
| `assets/logo-dark.svg` | Primary lockup on dark backgrounds |
| `assets/mark.svg` | Mark alone (avatars, docs sidebar) at 24 px or larger |
| `assets/favicon.svg` | App icon / favicon: solid crate only, on an ink rounded square (works at 16 px) |
| `assets/social-card.svg` / `.png` | 1280×640 repository social preview |

The wordmark is drawn as monoline strokes, so it needs no font.

**Small sizes:** below 24 px the dashed echo turns to noise. Use `favicon.svg` instead.

**Clear space:** keep space equal to the height of the crate's top face around the lockup.

**Don't:**
- recolor, rotate, outline or add effects to the mark
- make the echo solid (it must read as "previous", not "two products")
- remove the check from the solid crate
- combine the mark with the Rust logo or Ferris (Rust Foundation trademarks; sakofa is an
  independent project that works *with* cargo)

## Color

| Token | Hex | Role |
|---|---|---|
| Ink | `#0B1020` | Text, dark backgrounds, check on dark |
| Paper | `#F5F7FA` | Text on dark, light backgrounds, check on light |
| Tide | `#2DD4BF` | Brand accent, crate's left face, terminal prompt |
| Tide Light | `#99F6E4` | Crate top face |
| Tide Deep | `#0F766E` | Crate front face, echo on light, accent text on light |
| Tide Glow | `#5EEAD4` | Echo and highlights on dark |
| Slate | `#94A3B8` | Secondary text on dark |

Tide is an accent, never body text. On light backgrounds use Tide Deep for teal text.

## Typography

- **Headings and UI:** Inter (fallbacks: Segoe UI, Helvetica, Arial), bold for headlines.
- **Code and terminal:** JetBrains Mono (fallback: any monospace).

## Voice

Short, factual, measured. Every number names its scenario and is reproducible with
`scripts/bench.sh` or `scripts/scoreboard.sh`. Say which competitors were and weren't measured,
and say what sakofa does *not* speed up (a fresh edit is a tie with cargo).
