// What llms.txt says about this SDK (scripts/build-llms.mjs writes the files). In English on
// purpose: the files are for assistants, and English works best for them. The Go site
// replaces these texts with its own.
import { sites } from './theme/sites.mjs';

const here = sites[sites.current];

export default {
  projectName: here.title,
  summary:
    'An unofficial async Rust SDK for the monobank APIs (personal, corporate, corp-api, acquiring, installment, Open Banking). Guides with working code, the limits the bank really enforces, and rules for writing correct integrations. Not made by or affiliated with monobank.',
  details: [
    `These pages are the documentation of the unofficial SDK ${here.title}, written by its authors. They are not monobank's documentation: the bank's own is at https://api.monobank.ua/docs/ and https://monobank.ua/api-docs/acquiring.`,
    'The API reference of every item is generated from the code and lives on docs.rs. An Agent Skill with the same rules is in the repository, in skills/monobank.',
    'For apps on Laravel for Rust there is the monobank-laravel package (a service provider: clients from .env, webhooks as events, startup checks); its guide is among the pages below.',
  ],
  optionalLinks: [
    {
      label: 'Agent Skill (rules and examples for assistants)',
      url: `${here.repo}/tree/main/skills/monobank`,
    },
    { label: 'Architecture of the SDK', url: `${here.repo}/blob/main/ARCHITECTURE.md` },
    { label: 'Repository', url: here.repo },
  ],
  // Pages left out of llms-small.txt: about the project, not about writing code.
  smallExclude: ['about', 'rust-and-go'],
};
