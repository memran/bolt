# Async Primitives

The MVP includes the basic in-process primitives:

- `every("60s", function() ... end)`
- `queue:push("emails", payload)`
- `queue:consume("emails", function(job) ... end)`

Event bus and richer job backends are roadmap items.

