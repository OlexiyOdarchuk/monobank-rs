- Docs: the `web_axum` and `web_actix` examples mount the business token endpoint
  (`TokenEndpoint::into_router`, `TokenEndpoint::into_actix_resource`) when its
  credentials are set, and the web frameworks page and the skill show the actix-web form.
