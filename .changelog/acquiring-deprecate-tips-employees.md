- Acquiring: the tips and employee API (`EmployeeId`, `Employee`, `Client::employees`,
  `InvoiceRequest::tips_employee`, `TipsInfo`, `Invoice::tips_info` and `Invoice::tips`)
  is `#[deprecated]`. It is gone from the bank's current docs (spec v2412 and the
  portal) and may stop working; `GET /api/merchant/employee/list` still answered on
  2026-12-23. Nothing is removed.
