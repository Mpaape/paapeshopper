# ADR 0014 — An agent prepares what a person sells; the person finishes it

- Status: accepted
- Date: 2026-12-31
- Relates to: ADR 0011 (the official API of a store), ADR 0013 (an agent asks,
  a person confirms)

## Context

ADR 0013 left drafts of listings for later. Writing one takes photos, words and
facts, and an agent is good at the words. It is not good at the facts: a
listing that says "original" or "com garantia" binds the seller.

## Decision

1. **A draft stays here.** No tool, route or page sends one to a store. The
   person copies a ready draft and downloads its photos.
2. **Facts are apart from the text**: condition, original, sealed, warranty,
   invoice, voltage, capacity and defects. A fact an agent said waits until the
   person confirms it on the page Vender; another value waits again. A form saved
   with the same value confirms nothing.
3. **Fixed rules say whether a draft is ready** (`shopper-domain/src/drafts.rs`):
   title, text, price, condition, a photo, no fact and no photo that waits, no
   word of the text that claims a fact nobody stated, and no contact, address,
   link or document in the text. No model takes part.
4. **A photo is a file, never an address.** It is written again as a JPEG of at
   most 1600 pixels a side, without what the camera had put in it. One an agent
   sent waits until the person says that they took it or may use it.
5. **An agent changes any draft of its person and deletes only its own.** A page
   drawn before somebody else's change does not write over it.
6. **What others ask is counted, not guessed.** `suggest_price` counts whole
   prices of offers with every word asked for, in one condition and currency.
   Under five of them there is no median. Offers from the official API of a
   store are left out, because its terms do not let them be mixed with others.
7. A draft nobody changed for 90 days is deleted with its photos.

## Consequences

- Publishing, when a store permits it, starts from a draft that is ready and
  goes through a request of ADR 0013.
- The rules look for a few words. A claim made in other words passes them, so
  the person reads the text before copying it.
- Photos are not compared with those of other listings: the shop keeps the
  addresses of those pictures and not the pictures.
- What each store asks for (categories, longest title) is not checked.
