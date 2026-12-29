/** What a page of the settings tells the frame around it. */
class Place {
  /** the name of the page when it is not the one from pages.ts: a person, a server. '' = none, the page has a head of its own. */
  title = $state<string | null>(null);
  /** Swiftly Wish takes the requests: only then its pages are there. True until the server says otherwise. */
  wish = $state(true);
  /** the name an administrator just gave the server; '' = the one the frame has read */
  server = $state('');
  /** what stands on the right of the rows in the list, by path */
  values = $state<Record<string, string>>({});
}
export const place = new Place();
