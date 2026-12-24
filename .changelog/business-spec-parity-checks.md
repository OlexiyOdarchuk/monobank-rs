- `monobank-business`: `search_salary_contacts` sends no `query` when it is empty (the spec
  makes it optional) and counts its 3-character minimum without trimming, so a query of
  spaces is sent. `upload_payslips` refuses an identification longer than 50 characters
  and a payslip line with an empty name before sending.
