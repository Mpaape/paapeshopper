# ADR 0012 — A device calls the shop, and reads a store only after its owner says yes

- Status: accepted
- Date: 2026-12-30
- Replaces: points 1, 3 and 5 of ADR 0008 and its HTTP bridge
- Relates to: ADR 0004 (accounts), ADR 0005 (policy gates), ADR 0011 (the
  official API of a store, which comes before a device)

## Context

ADR 0008 put an HTTP server beside the Android, and the shop called it. That
needs a port open on a person's computer and a route from the shop to it, and
the shop in a cluster never had one. The routine behind it returned only the
first product and got lost when the application was on another screen.

ADR 0008 also accepted the risk to the account before the terms of the stores
were read. They were read on 2026-12-30: most forbid automatic reading with an
account.

## Decision

1. **The device calls the shop.** `paapeshopper-aparelho` runs on the computer
   the Android is joined to and opens outgoing HTTPS calls: one that waits up
   to 25 seconds for work, and one for each thing it read. Nothing listens on
   that computer.
2. **It is paired once**, with a code of eight letters shown in Lojas,
   Aparelhos. The code lasts ten minutes and works once. The device then has a
   token that opens its own work and nothing else; the shop keeps its hash. The
   device belongs to who made the code, and who made it can take it away.
3. **Every store is off for a device until the owner of the account says yes**,
   store by store, on a page that shows what its terms say, what of them could
   not be read, and the risk. The day and the reading of the terms are kept
   (`device_consents`), and the audit log has it. A new reading of the terms
   asks again. A store whose terms nobody read cannot be turned on. The enable
   switch of a source does not replace this, and neither REST nor MCP offers it.
4. **It answers only a person who searches on the page.** Monitors, MCP, REST,
   the command line and the paapeOS action go without it. Behind paapeOS, a
   session opened with a token counts as a program. A page that refreshes itself
   shows the search there is and never starts one, and a page a browser opens
   ahead of the person is refused.
5. **A verification, a lost session or an unknown screen stops the store** for
   that person on all their devices, because it is the same account. It stays
   stopped, also over a restart, until the person says on the page that it is
   solved. No clock ends it, and nothing tries again.
6. **Work goes to a free device**, one at a time in each. A device silent for 40
   seconds loses its work to another one. What it had already read stands.
7. **An application is a description** (`crates/shopper-device/apps/*.yaml`):
   the address to open, how a card and its parts are recognised, what tells that
   a person is needed, and the way to the link. A description nobody compared
   with a real screen has `proven: false` and is not searched.
8. **The list is read by its tree, not by pixels.** Screens overlap when they
   scroll, and what is unique in both says how far the list moved. A card is
   told when it was seen from its first line to its last. If two screens
   contradict each other nothing is joined. The price is never the instalment.
   A list ends when it stands still twice, because a touch may be lost. A list
   below other words, or a whole list without one price, is an unknown screen.
   An amount said in a way not known is none, never a part of it.
9. **What is read belongs to that person**: listings have the scope
   `person:<id>`, and pictures (cut from the screen, up to 60 kB) last three
   days. The same words are answered from memory for ten minutes.
10. **The program only opens an address, scrolls, touches a title, share and
    back.** It has no way to type, install or run a command, and the text it
    shares goes to nobody.

## What was compared

On 2026-12-30, before the terms were read, screens of Mercado Livre were
recorded on a device with the account of its owner. No search was made after
that. The 22 whole offers of those recordings were read again by
`paapeshopper-aparelho conferir` and compared with their pictures: prices with
and without cents, by Pix, the price before and instalments were right in all.
The tests have some of those screens with every product, store and address
changed for an invented one.

The whole path is also tried on a clean Android without an account, with a page
of an invented shop in the place of the application
(`.github/workflows/device.yml`). It has thirty offers; the run keeps twenty of
them beside their pictures (`precos-conferidos`), and follows the page of the
shop from the code to a device that is on, through a restart of the Android.

AliExpress has a description and is not proven: on the virtual device it closed
itself when its results opened.

## Consequences

- A fresh installation reads nothing by device, and says why.
- `/api/v1/devices/*` must pass a proxy that asks for sign-in: it has a token of
  its own.
- An application that changes its screens stops until someone looks at it.
- The identity of an offer is its title, seller and price, because the list has
  no number. A new price is a new offer, so there is no price history and no
  monitor for what a device read.
- An address of a results page is a search by whoever opens it, also from a link
  or a tab brought back by the browser.
- After scrolling, Mercado Livre hides the words of the search. If somebody opens
  another list there and scrolls it in the same moment, it cannot be told apart
  by its words; its offers keep their own prices.
- The yes lowers no risk. Terms may still be broken, and the store may suspend
  the account.
