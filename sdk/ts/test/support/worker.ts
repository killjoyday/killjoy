// The Worker the workerd test run loads. The tests import the SDK
// themselves; this only has to exist.

export default {
  fetch(): Response {
    return new Response("the tests run inside this Worker's runtime");
  },
};
