declare module "virtual:bandplans" {
  const plans: import("./lib/bandplan").Bandplan[];
  export default plans;
}
