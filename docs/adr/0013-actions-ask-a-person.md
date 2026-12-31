# ADR 0013 — An agent asks, a person confirms: requests, limits and history

- Status: accepted
- Date: 2026-12-30
- Amends: ADR 0004, point 7, and ADR 0006, point 5 (both said that no tool has
  to do with a purchase)
- Relates to: ADR 0009 (the sign-in of paapeOS), ADR 0011 (the official API of
  a store), ADR 0012 (devices)

## Context

An agent should be able to search, read, watch, ask, advertise and buy for a
person. Until now it could do the first three, and the rest was forbidden
because nothing stood between the word of a program and a store.

Two findings came first:

- `POST /login` accepted any token and gave back a browser session. An agent
  with a token to read could open the pages and use their forms.
- `idempotent` looked up the key, ran the operation and wrote the key last. Two
  equal calls at the same moment ran it twice.

## Decision

1. **No tool acts in a store.** A tool that would act creates a **request**. The
   request says what would happen, where, for how much and in whose name, and
   waits for the person.
2. **Confirming is not a tool.** It exists only in a page opened by a person
   paapeOS vouched for (ADR 0009). MCP, REST, the app protocol, the token of an
   agent, a session opened with a personal token and the installation token have
   no way to confirm, to see or change limits, or to make a token for an agent.
   An installation without the sign-in of paapeOS has no confirmation, and
   there the tools that ask are off.
3. **A token is of the person or of one agent.** The token of an agent works for
   REST and MCP, opens no page, ends in 90 days and holds neither
   `admin:sources` nor `accounts:manage`. The scopes that ask for an action are
   only for it, so the history can say which agent asked. The installation
   token does not have them.
4. **A purchase ends before the payment.** Confirming shows the link to the
   offer, as the shop recorded it. The person pays in the store, by hand, and
   then says "Paguei" or "Não comprei". There is no tool for a cart, a payment,
   an address or a coupon, and adding one needs another ADR.
5. **What is confirmed is what was seen.** A request keeps its content and the
   digest of it, and the form carries the digest. The price is read when the
   request is made, when its page opens and when the person confirms. A higher
   total, another title, seller, condition or kind of price, or an offer that is
   gone, makes it `changed`: the earlier yes does not hold. When the store cannot
   be read again, or shows a bid or a price from which it starts where the price
   was, the page says from when the price is.
6. **The same request is made once.** Its identity is the person, the kind, the
   store, the listing and the variant. A unique key in the database refuses a
   second one while the first is open, and for seven days after the yes, with
   any idempotency key and from any agent. Only the person can ask again.
7. **Everything starts closed.** Without limits no request can be made. The
   person sets how much per purchase and per month, in which stores, at which
   hours, and which sellers are refused. A stricter limit holds at once; a wider
   one asks for the confirmation code and holds after one hour. At most three
   requests wait at a time, each agent makes at most five requests in a local
   day (cancelled ones count), the same question on a listing is refused after
   three times, and an agent takes back only its own. After three refusals in a
   row no agent may ask for that kind for 24 hours. Asking the same thing again
   does not send a new notice.
8. **"Parar tudo"** cancels what waits and refuses what is new. It asks for
   nothing. Going on again asks for the code.
9. **A code of its own proves the person**, until paapeOS tells applications
   when it last proved who the person is. It is chosen on the page, kept as
   Argon2id, and closed for an hour after five wrong ones. Somebody who forgot
   it takes it away with a command on the server, not on the page. It is asked
   to widen a limit, to go on after "Parar tudo", to make a token for an agent,
   and for the kinds that will act in a store by themselves.
10. **Kinds that act by themselves** (publishing is the first one planned) also
    ask for the price typed again and wait 60 seconds after the yes, when they
    can still be taken back. If the program is cut in the middle the request
    becomes `uncertain` and is never repeated. No such kind is connected in this
    release: `publish` has rules and tests, no tool and nothing that runs it.
11. **The key is written before the operation runs.** The second of two equal
    calls waits for the answer of the first. A call cut in the middle says that
    its end is not known.
12. **Everything is in a history the person reads**, one line for each fact, of
    that person only. The texts of a request are in another table and end
    sooner than the line.
13. **What a store allows is a file**, `catalog/actions/<store>.json`: for each
    action the way there is (`public_page`, `official_api`, `device`, `by_hand`,
    `forbidden` or `unverified`), what it needs, what the terms say and when
    they were read. What nobody checked, or checked more than 180 days ago, is
    `unverified`. The tool
    `get_store_capabilities` answers from it.
14. **What a store or a seller wrote is data.** Tools that ask take only the
    identifiers this shop gave. The page of a request is drawn from its fields;
    a title is quoted and cut, and what the agent says stands apart under its
    own label. Contacts inside the text of a listing are covered before an agent
    reads them, and letters nobody sees are left out: a program would read orders
    where the person sees nothing.
15. **What is kept has an end**, by date, in `shopper-engine/src/retention.rs`
    and in `docs/operations.md`. A listing read with an account of the person
    is kept for 24 hours, who sells a public one for 30 days, a request that led
    to nothing for 30 days, a purchase for a year, the history for 180 days.
    What a person keeps, as a favorite or a monitor, stays while they keep it. A
    seller who asks is erased, and a digest beside the database, not in it,
    makes an old copy that is restored forget them too.

## Consequences

- An agent that obeys the text of a listing makes at most one request, inside
  the limits, beside the list of what it had read.
- A program that controls the open browser of the person can press the button.
  paapeOS says the same of its own requests. The payment by hand is what remains.
- The limit of the month counts what was confirmed here. It does not see what
  the person buys elsewhere.
- The first limits take one hour to hold, like any wider one.
- A token given to an agent before this release is a personal one and still
  opens the pages with its own scopes, though no page of requests. It should be
  revoked and made again as the token of an agent.
- Whether the link opens the application of a store on a telephone depends on
  the store and on the telephone, and was not tried on one.

## Not here

Asking and answering questions, messages, publishing, own
purchases and sales, and signing in to a store through the screen of a device.
Each needs the permission of the store or a decision of the owner of the
account. Drafts of listings are in ADR 0014.
