- The async client sends `Content-Length: 0` with a `POST`, `PUT` or `PATCH` that has no
  body (such as `POST /personal/auth/request`), as the blocking client and Go's net/http
  do (RFC 9110 §8.6); before, it sent no length at all. `GET` and `DELETE` are unchanged.
