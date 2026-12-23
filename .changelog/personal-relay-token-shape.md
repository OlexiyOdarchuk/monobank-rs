- The personal webhook relay refuses a value that cannot be a monobank token (longer
  than 128 bytes, or with a byte outside `A-Z a-z 0-9 - _ . ~ + / =`) without asking
  the bank, as one failed credential. The rule is shared with go-monobank-sdk.
