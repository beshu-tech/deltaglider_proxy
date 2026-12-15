// What the classic Event Delivery and Event Log pages say about the server. Each text names its facts in eventDeliveryTexts.test.ts.
import { DESTINATIONS_CAPTION } from '../next/deliveryView';

/** Help of the Enable delivery switch. */
export const ENABLE_HELP =
  'Sends object events (create, delete and copy) to the destinations below. Delivery is active only while it is on and at least one destination with a receiver is on. While it is not active, the proxy deletes the events that nothing reads, at each check, and keeps the events that event-driven replication has not read yet. Turning delivery on sends the events that are still in the event log, then every new event.';

/** Hint of the empty Event Log. */
export const RECORDS_HINT =
  'The proxy records an event only while something reads it: delivery with a destination that is on, or a replication rule that is on while Replication is on. A reader that stopped less than an hour ago counts too.';

/** Help of Delivered retention. */
export const RETENTION_HELP =
  'Delivered events older than this are deleted, once event-driven replication has read them. With 0s there is no age limit, but Delivered max rows still limits them.';

/** The description of the Destinations card: the text of the new page. */
export const DESTINATIONS_HELP = DESTINATIONS_CAPTION;

/** Why a failed event stays failed, in a confirmation. */
export const FAILED_WHY = 'Each of them used all its attempts, or failed with an error that no retry can fix. A requeue would only fail again against a target that is still broken.';

/** The second line of a failed event in the Timing cell. */
export const FAILED_STEP = 'failed for good';
