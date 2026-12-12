---
description: git ex signing-key should enable git signing and fix user.email
---

Running git ex signing key and choosing a signing key should be enough
to actually enable signing. Recently found that on a new system,
user.email was set to {user}@{machine}, so setting the signing key to
one with identity "Early Ehlinger <earlye@gmail.com>" created a mismatch.
Further, commit.gpgsign was not set to true, so git committing wasn't even
trying to sign.

