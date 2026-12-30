- Docs: the `web_axum` and `web_actix` examples mount the whole business webhook, the token
  endpoint (`TokenEndpoint::into_router`, `TokenEndpoint::into_actix_resource`) and the
  payment receiver, when its three variables are set, and do not start with only some of
  them. The web frameworks page and the skill show the actix-web form of the token endpoint;
  the page says how to replace the token secret and to limit slow request bodies in the proxy.
