- The `web_axum` and `web_actix` examples stop on SIGTERM as well as Ctrl+C (Unix), relay first,
  within a time limit; a second signal ends the stop at once. The web frameworks page says how
  long Docker, Kubernetes and systemd have to wait.
