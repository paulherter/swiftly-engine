/** Linux on a desk, where browsers often draw without the graphics chip: a blur over the whole width then costs every picture of a scroll. */
export const drawsSoft = (agent: string): boolean => /Linux/i.test(agent) && !/Android/i.test(agent);
