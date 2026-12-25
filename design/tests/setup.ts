import "@testing-library/jest-dom";
import { configure } from "@testing-library/react";

// A busy CI machine can need more than the default second to draw a page. A wait still ends the moment it is met.
configure({ asyncUtilTimeout: 5000 });
