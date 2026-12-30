# ADR 0010 — Many stores: shared platforms, robots.txt and shared places

- Status: accepted
- Date: 2026-12-30

## Context

Three stores answered and 109 were a list. Most Brazilian shops run on a few
platforms, so a reader for each store would write the same thing dozens of
times. A search of sixty stores is also another kind of work than a search of
three: it must not ask more than a small machine can read, must not wait for the
slowest, and must not depend on a review of robots.txt done once by hand. That
review had failed already: two of the three certified stores close, in
robots.txt, the address that was being read.

## Decision

1. **A platform writes the operations, a store writes its names.** The
   operations of VTEX, WooCommerce and Oracle Commerce Cloud are templates in
   the manifest format, embedded in the program. VTEX answers have a typed
   reader, which keeps only the fields used out of answers of megabytes.
2. **robots.txt is asked by the transport**, for each origin once a day and
   before every address, redirects included, with the `robotstxt` crate (a port
   of Google's matcher). A missing file allows; a refused one (401, 403, 429 or
   a challenge) is a refusal of the store, which is stricter than RFC 9309; one
   that fails means "not now". An official interface asked with the person's own
   key is not asked for one. The program names itself
   `shopper-reader/0.2 (self-hosted price search)`, which says nothing about who
   runs it.
3. **When the letter of robots.txt allows and the rest is doubtful, the store
   comes turned off.** Some stores close their search pages or `ft=` addresses
   and say nothing of the interface behind them. `enabled: false` with an access
   basis that permits collection means "off from the start"; a person decides.
   An access basis that does not permit it still cannot be turned on.
4. **Places are shared.** At most eight stores are asked at a time by all
   searches and monitors together (`search_source_concurrency`); one store has
   12 seconds (`search_source_seconds`) and then gives its place to the next;
   the ones that failed last time go last; a search ends after 45 seconds.
   Pages are read one at a time in the whole process, away from the threads
   that answer requests.
5. **Offers of one product stand together by the code printed on it** (EAN or
   UPC, checked, in 14 digits), and only with the same condition. An offer
   without a code stands alone: a like title is not proof.
6. **A monitor of every store has a baseline for each store.** With dozens of
   stores one is always silent, and waiting for all of them would mean never
   starting. A store that answers later starts from its own first answer, so
   nothing old is told as new. A monitor that names its stores still waits for
   all of them (`AC-21`).
7. **An equal answer is not another row.** The first and the last of a stretch
   of equal answers are kept. Listings nobody kept, watches or was told about
   are forgotten 90 days after they were last seen.
8. **A person can ask all of them.** `source ask` puts a real search to every
   store and compares the answer with `catalog/answers.json`. It is not run by
   the scheduler or by CI: hosted runners ask from other addresses, and a store
   may answer them differently.

9. **A result has the words that were typed.** Stores answer a word they do not
   have with whatever is near it, and with sixty of them that noise buries the
   answers. `shopper-domain::matching` compares whole words in the title, the
   category and the address, with fixed lists of units and of a few double
   names; the stores have no rule of their own. A listing with none of the words
   is left out and counted, unless no store has any. One with some of them is
   shown when a person asks. Relevance gives the stores turns, or the first one
   to have twelve listings would fill the first page.
10. **A price says what it is a price of.** Two large stores show the price for
   Pix in the same place as any other, and a product with several sizes has the
   price of one of them. They are told as `pix` and `from`.

## Consequences

- A new store on a known platform is a file of fifteen lines, a recorded answer
  and a live run.
- The first search after a start asks each robots.txt too.
- A price in Pix and a price by card are both shown as the store states them;
  a store whose product page states another price than its search is searched
  but not watched.
- Measured on 2026-12-30 with a debug build on a desktop: 57 stores, the first
  answers after 2.4 seconds, all of them after 10, at most 55 MB of memory. It
  was not measured on a machine of two weak cores.
