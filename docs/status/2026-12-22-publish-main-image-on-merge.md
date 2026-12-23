- **2026-12-22 · Publish the fleet image on every merge:** Claude, in review.
  `publish-main-image.yml` builds the newest `main` after each merge and moves
  `:main` forward, and `make docker-image-up` accepts an image a few merges
  behind the checkout. Next: land, then confirm a real merge publishes. See
  [OPERATIONS.md](../OPERATIONS.md) "The fleet registry".
