import { defineCollection } from 'astro:content';
import { z } from 'astro/zod';
import { docsLoader, i18nLoader } from '@astrojs/starlight/loaders';
import { docsSchema, i18nSchema } from '@astrojs/starlight/schema';

export const collections = {
  docs: defineCollection({
    loader: docsLoader(),
    schema: docsSchema({
      extend: z.object({
        // The page on the other SDK's site that says the same thing for its language,
        // as a path below that site's language folder: `guides/personal/rates`. The
        // "Rust | Go" switch in the header links there; without it, to the home page.
        counterpart: z.string().optional(),
      }),
    }),
  }),
  i18n: defineCollection({
    loader: i18nLoader(),
    schema: i18nSchema({
      // Strings of the theme's own components (theme/*.astro).
      extend: z.object({
        'sdkSwitch.label': z.string().optional(),
        'sdkSwitch.rust': z.string().optional(),
        'sdkSwitch.go': z.string().optional(),
        'sdkSwitch.goTitle': z.string().optional(),
        'languageLink.label': z.string().optional(),
        'languageLink.title': z.string().optional(),
        // The alt text of the link-preview picture (og:image:alt).
        ogImageAlt: z.string().optional(),
      }),
    }),
  }),
};
