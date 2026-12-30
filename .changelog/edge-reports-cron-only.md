- The report endpoint at monobank.ishawyha.dev only checks and stores a report; its hourly
  cron opens and updates the issues, at most 5 new ones a day and one per behaviour. KV has no
  atomic counter, and many apps report the same change of the bank in the same minute.
