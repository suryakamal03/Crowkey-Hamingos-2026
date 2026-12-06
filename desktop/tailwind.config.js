/** @type {import('tailwindcss').Config} */
export default {
  content: ["./index.html", "./src/**/*.{ts,tsx}"],
  theme: {
    extend: {
      colors: {
        crow: {
          bg: "#F5F7FA",
          surface: "#FFFFFF",
          surface2: "#F3F6F9",
          border: "#E0E5EB",
          primary: "#71849B",
          muted: "#748191"
        }
      },
      boxShadow: {
        orb: "0 0 70px rgba(59, 130, 246, 0.3)"
      }
    }
  },
  plugins: []
};
