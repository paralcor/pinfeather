import {startEditorBroker} from "./broker.mjs";
import {approvedOrigin} from "./site-policy.mjs";

startEditorBroker(chrome, approvedOrigin);
